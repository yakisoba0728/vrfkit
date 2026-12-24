//! File-backed chunk sources shared by the Reader and CLI decode passes.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

use vrf_container::{
    ChunkType, ContainerError, ContainerReadError, MAX_ENCODED_CHUNK_SIZE, Preamble,
    read_chunk_header, read_preamble, read_replay_data, read_replay_data_into,
};

use crate::error::{CliError, io_at, open_input};
use crate::pass::{Chunk, Replay};

pub(crate) struct FileInput {
    path: PathBuf,
    main: FileChunks,
}

/// An independent cursor for the optional CLI checkpoint pass. It never
/// reads ReplayData or Event bodies and buffers one checkpoint at a time.
#[cfg(feature = "export")]
pub(crate) struct CheckpointInput(FileChunks);

struct FileChunks {
    file: File,
    len: u64,
    position: u64,
}

/// A decompressed ReplayData chunk and the payload bytes no reader consumed,
/// or the failure to produce one.
type Decompressed = Result<(Vec<u8>, usize), CliError>;

fn read_error(error: ContainerReadError) -> CliError {
    match error {
        ContainerReadError::Io(error) => CliError::Io(error),
        ContainerReadError::Container(error) => CliError::Container(error),
    }
}

impl FileInput {
    pub fn open(path: &Path) -> Result<(Preamble, Self), CliError> {
        let (mut file, len) = open_input(path)?;
        let preamble = read_preamble(&mut file).map_err(read_error)?;
        let position = preamble.remaining_offset as u64;
        Ok((
            preamble,
            Self {
                path: path.to_path_buf(),
                main: FileChunks {
                    file,
                    len,
                    position,
                },
            },
        ))
    }

    /// The file's length when it was opened, which every cursor holds fixed.
    pub fn len(&self) -> u64 {
        self.main.len
    }

    /// Open before the main pass begins, using the same validated extent.
    /// Independent handles keep checkpoint parsing and main prefetch parallel.
    #[cfg(feature = "export")]
    pub fn checkpoints(&self) -> Result<CheckpointInput, CliError> {
        self.main.reopen(&self.path).map(CheckpointInput)
    }

    pub fn for_each_chunk(
        self,
        replay: &Replay<'_>,
        on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError> {
        self.for_each_chunk_with_checkpoints(replay, false, on_chunk)
    }

    /// Every chunk's type and declared size in file order, validated against
    /// the file's length like every other walk, and no payload read or
    /// decompressed: each body is seeked over. `inspect` counts with this.
    pub fn for_each_header(
        self,
        on_header: &mut dyn FnMut(ChunkType, usize),
    ) -> Result<(), CliError> {
        let Self { mut main, .. } = self;
        while let Some((kind, size)) = main.next_header()? {
            on_header(kind, size);
            main.skip_payload(size)?;
        }
        Ok(())
    }

    pub fn for_each_chunk_with_checkpoints(
        self,
        replay: &Replay<'_>,
        checkpoints: bool,
        on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError> {
        self.walk(replay, checkpoints, false, &mut |_, _| Ok(()), on_chunk)
    }

    /// Walk every chunk in file order. Unless `serial`, a second cursor opened
    /// here reads and decompresses the next ReplayData chunk on a helper
    /// thread; serial walks open no second handle and start no thread.
    pub(crate) fn walk(
        self,
        replay: &Replay<'_>,
        checkpoints: bool,
        serial: bool,
        progress: &mut dyn FnMut(u64, u64) -> Result<(), CliError>,
        on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError> {
        let (compressed, encrypted) = (replay.compressed, replay.encrypted);
        let Self { path, main } = self;
        if serial {
            return walk_chunks(
                main,
                checkpoints,
                Prefetched::Inline {
                    compressed,
                    encrypted,
                },
                progress,
                on_chunk,
            );
        }
        // Like the slice path, both cursors scan small chunk headers, but
        // each payload is read by one cursor only. A helper serving Event
        // chunks on this rendezvous would stop looking ahead at every
        // event, serializing decompression with the packet decode pass.
        let ahead = main.reopen(&path)?;
        thread::scope(|scope| {
            let (tx, rx) = sync_channel(0);
            scope.spawn(move || prefetch(ahead, compressed, encrypted, &tx));
            walk_chunks(
                main,
                checkpoints,
                Prefetched::Helper { chunks: &rx },
                progress,
                on_chunk,
            )
        })
    }
}

/// Where ReplayData plaintext comes from.
enum Prefetched<'a> {
    /// Read and decompressed in the walk itself.
    Inline { compressed: bool, encrypted: bool },
    /// Decompressed by the helper thread into a buffer of its own for each
    /// chunk. Recycling two buffers instead kept both fully resident, which
    /// raised `validate`'s peak on a 48 MB replay from 31 to 35 MiB: a fresh
    /// zeroed allocation is resident only as far as the codec has filled it.
    Helper { chunks: &'a Receiver<Decompressed> },
}

/// The helper thread's loop: every ReplayData chunk, decompressed in file
/// order. It ends at the end of the file, at its first error (sent in
/// order) or when the walk stops listening.
fn prefetch(
    mut ahead: FileChunks,
    compressed: bool,
    encrypted: bool,
    tx: &SyncSender<Decompressed>,
) {
    loop {
        let next = (|| {
            while let Some((kind, size)) = ahead.next_header()? {
                if kind == ChunkType::ReplayData {
                    return read_replay_data(&mut ahead.file, size, compressed, encrypted)
                        .map(Some)
                        .map_err(read_error);
                }
                ahead.skip_payload(size)?;
            }
            Ok::<_, CliError>(None)
        })();
        match next {
            Ok(Some(plain)) => {
                if tx.send(Ok(plain)).is_err() {
                    break;
                }
            }
            Ok(None) => break,
            Err(error) => {
                let _ = tx.send(Err(error));
                break;
            }
        }
    }
}

fn walk_chunks(
    mut main: FileChunks,
    checkpoints: bool,
    replay_data: Prefetched<'_>,
    progress: &mut dyn FnMut(u64, u64) -> Result<(), CliError>,
    on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
) -> Result<u64, CliError> {
    let mut unknown = 0;
    let mut payload = Vec::new();
    while let Some((kind, size)) = main.next_header()? {
        match kind {
            ChunkType::ReplayData => match &replay_data {
                // The callback borrows the data only until it returns, so a
                // serial walk can use the same buffer for every chunk type.
                Prefetched::Inline {
                    compressed,
                    encrypted,
                } => {
                    let unread = read_replay_data_into(
                        &mut main.file,
                        size,
                        *compressed,
                        *encrypted,
                        &mut payload,
                    )
                    .map_err(read_error)?;
                    on_chunk(Chunk::ReplayData(&payload, unread))?;
                }
                Prefetched::Helper { chunks } => {
                    main.skip_payload(size)?;
                    let (plain, unread) = chunks.recv().map_err(|_| {
                        CliError::Usage("the decompression thread stopped".to_owned())
                    })??;
                    on_chunk(Chunk::ReplayData(&plain, unread))?;
                }
            },
            ChunkType::Event => {
                on_chunk(Chunk::Event(main.read_payload(size, &mut payload)?))?;
            }
            ChunkType::Checkpoint if checkpoints => {
                on_chunk(Chunk::Checkpoint(main.read_payload(size, &mut payload)?))?;
            }
            ChunkType::Checkpoint => {
                // Main-only callers count snapshots without buffering.
                main.skip_payload(size)?;
                on_chunk(Chunk::Checkpoint(&[]))?;
            }
            ChunkType::Unknown(_) => {
                main.skip_payload(size)?;
                unknown += 1;
            }
            ChunkType::Header => main.skip_payload(size)?,
        }
        progress(main.position, main.len)?;
    }
    Ok(unknown)
}

#[cfg(feature = "export")]
impl CheckpointInput {
    pub fn for_each_chunk(
        self,
        on_checkpoint: &mut dyn FnMut(&[u8]) -> Result<(), CliError>,
    ) -> Result<(), CliError> {
        let Self(mut chunks) = self;
        let mut payload = Vec::new();
        while let Some((kind, size)) = chunks.next_header()? {
            if kind == ChunkType::Checkpoint {
                on_checkpoint(chunks.read_payload(size, &mut payload)?)?;
            } else {
                chunks.skip_payload(size)?;
            }
        }
        Ok(())
    }
}

impl FileChunks {
    /// A second read-only handle on the same file and extent, positioned where
    /// this cursor stands. `try_clone` shares the OS file position on some
    /// platforms, and the documented input contract excludes concurrent file
    /// replacement.
    fn reopen(&self, path: &Path) -> Result<Self, CliError> {
        let mut file = File::open(path).map_err(|error| io_at(path, error))?;
        if file.metadata()?.len() != self.len {
            return Err(std::io::Error::other("replay length changed while opening").into());
        }
        file.seek(SeekFrom::Start(self.position))?;
        Ok(Self {
            file,
            len: self.len,
            position: self.position,
        })
    }

    /// Validate a header against the complete file length before reading or
    /// seeking over its payload. `position` then names the next chunk header.
    fn next_header(&mut self) -> Result<Option<(ChunkType, usize)>, CliError> {
        let available = self.len.saturating_sub(self.position);
        let header = read_chunk_header(&mut self.file, available).map_err(read_error)?;
        if let Some((_, size)) = header {
            self.position += 8 + size as u64;
        } else if self.file.metadata()?.len() != self.len {
            return Err(std::io::Error::other("replay length changed while reading").into());
        }
        Ok(header)
    }

    /// Return just the body declared by the last header. Keep any initialized
    /// suffix so a small Event between large ReplayData chunks does not force
    /// the serial decoder to zero those bytes again. Only buffered bodies
    /// need the size cap. Check it and reserve before reading any bytes.
    fn read_payload<'a>(
        &mut self,
        size: usize,
        buf: &'a mut Vec<u8>,
    ) -> Result<&'a [u8], CliError> {
        if size > MAX_ENCODED_CHUNK_SIZE as usize {
            return Err(ContainerError::InvalidChunkSize {
                size: i32::try_from(size).unwrap_or(i32::MAX),
            }
            .into());
        }
        if buf.len() < size {
            buf.try_reserve_exact(size - buf.len()).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::OutOfMemory,
                    format!("cannot reserve {size} bytes for a chunk"),
                )
            })?;
            buf.resize(size, 0);
        }
        if let Err(error) = self.file.read_exact(&mut buf[..size]) {
            buf.clear();
            return Err(error.into());
        }
        Ok(&buf[..size])
    }

    fn skip_payload(&mut self, size: usize) -> Result<(), CliError> {
        // For an empty body the header read already reached the next header.
        if size != 0 {
            self.file.seek(SeekFrom::Start(self.position))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pass::replay_fixtures::replay_data;
    use vrf_testkit::{
        Info, TestDir, archive_with_unread_input, chunk, header_payload, replay_info,
    };

    #[test]
    fn mixed_chunk_walk_exposes_only_the_current_payload() {
        let dir = TestDir::temp();
        let path = dir.join("walk.vrf");
        let data_chunk = |plain: &[u8], unread: usize| {
            let archive = archive_with_unread_input(plain, unread);
            chunk(1, &replay_data(&archive, plain.len()))
        };
        let info = Info {
            compressed: true,
            ..Info::default()
        };
        let mut data = replay_info(&info);
        data.extend(chunk(0, &header_payload()));
        data.extend(data_chunk(b"large replay data", 0));
        data.extend(chunk(3, b"small event"));
        data.extend(chunk(2, b"cp"));
        data.extend(chunk(3, b""));
        data.extend(data_chunk(b"short", 3));
        std::fs::write(&path, data).unwrap();
        for serial in [true, false] {
            let (preamble, input) = FileInput::open(&path).unwrap();
            let replay = Replay::new(&preamble);
            let mut index = 0;
            let mut check = |chunk: Chunk<'_>| {
                match (index, chunk) {
                    (0, Chunk::ReplayData(d, 0)) => assert_eq!(d, b"large replay data"),
                    (1, Chunk::Event(d)) => assert_eq!(d, b"small event"),
                    (2, Chunk::Checkpoint(d)) => assert_eq!(d, b"cp"),
                    (3, Chunk::Event(d)) => assert!(d.is_empty()),
                    (4, Chunk::ReplayData(d, 3)) => assert_eq!(d, b"short"),
                    _ => panic!("unexpected chunk {index} with serial={serial}"),
                }
                index += 1;
                Ok(())
            };
            let unknown = input
                .walk(&replay, true, serial, &mut |_, _| Ok(()), &mut check)
                .unwrap();
            assert_eq!((unknown, index), (0, 5));
        }
    }
}
