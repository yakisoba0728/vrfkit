//! Slice and file chunk sources shared by the Reader and CLI decode passes.

#[cfg(feature = "vrfview-browser")]
pub(crate) mod bounded;
pub mod index;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread;

use vrf_container::{
    ChunkIterator, ChunkType, ContainerError, ContainerReadError, MAX_ENCODED_CHUNK_SIZE, Preamble,
    decompress_replay_data_into, read_chunk_header, read_preamble, read_replay_data_into,
};

use crate::error::{CliError, io_at, open_input};
use crate::pass::{Chunk, Replay};
use crate::{
    ReadError, ReadOptions, ReplayReader, ReplaySummary,
    gameplay::{MatchBuilder, MatchError, MatchSummary},
};

/// Collect the same match and private replay summary as [`crate::gameplay::read_path`]
/// from borrowed replay bytes. No filesystem access is needed.
pub fn read_gameplay(data: &[u8]) -> Result<(MatchSummary, ReplaySummary), ReadError<MatchError>> {
    let mut builder = MatchBuilder::default();
    let options = ReadOptions::default()
        .with_wire_routes(MatchBuilder::WIRE_ROUTES)
        .with_movement_rows(false);
    let replay = ReplayReader.read_with_options(data, options, |e| builder.observe(&e))?;
    let game = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((game, replay))
}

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
        let Self { path, main } = self;
        let ahead = if serial {
            None
        } else {
            Some(Cursor::File(main.reopen(&path)?))
        };
        Cursor::File(main).walk(ahead, replay, checkpoints, progress, on_chunk)
    }
}

/// The slice walk lends Event and Checkpoint payloads without copying.
pub(crate) fn for_each_chunk(
    data: &[u8],
    replay: &Replay<'_>,
    mut on_chunk: impl FnMut(Chunk<'_>) -> Result<(), CliError>,
) -> Result<u64, CliError> {
    #[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
    {
        walk_slice_serial(data, replay, &mut on_chunk)
    }
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    {
        let cursor = || Cursor::Slice(ChunkIterator::new(data, replay.first_chunk), data);
        cursor().walk(
            Some(cursor()),
            replay,
            true,
            &mut |_, _| Ok(()),
            &mut on_chunk,
        )
    }
}

#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
fn walk_slice_serial(
    data: &[u8],
    replay: &Replay<'_>,
    on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
) -> Result<u64, CliError> {
    Cursor::Slice(ChunkIterator::new(data, replay.first_chunk), data).deliver(
        replay,
        true,
        &mut |_, _| Ok(()),
        on_chunk,
        None,
    )
}

enum Cursor<'a> {
    File(FileChunks),
    Slice(ChunkIterator<'a>, &'a [u8]),
}

/// A borrowed slice or a file cursor positioned at a validated body. Finish
/// reading or skipping it before asking that cursor for another header.
enum Body<'a> {
    File(&'a mut FileChunks, usize),
    Slice(&'a [u8]),
}

impl<'a> Body<'a> {
    fn skip(self) -> Result<(), CliError> {
        if let Self::File(file, size) = self {
            file.skip_payload(size)?;
        }
        Ok(())
    }

    fn read(self, buf: &'a mut Vec<u8>) -> Result<&'a [u8], CliError> {
        match self {
            Self::File(file, size) => file.read_payload(size, buf),
            Self::Slice(bytes) => Ok(bytes),
        }
    }

    fn inflate(self, replay: &Replay<'_>, buf: &mut Vec<u8>) -> Result<usize, CliError> {
        let (compressed, encrypted) = (replay.compressed, replay.encrypted);
        match self {
            Self::File(file, size) => {
                read_replay_data_into(&mut file.file, size, compressed, encrypted, buf)
                    .map_err(read_error)
            }
            Self::Slice(bytes) => Ok(decompress_replay_data_into(
                bytes, compressed, encrypted, buf,
            )?),
        }
    }
}

impl Cursor<'_> {
    fn next(&mut self) -> Result<Option<(ChunkType, Body<'_>)>, CliError> {
        Ok(match self {
            Self::File(file) => file
                .next_header()?
                .map(|(kind, size)| (kind, Body::File(file, size))),
            Self::Slice(chunks, data) => chunks.next_chunk()?.map(|c| {
                (
                    c.chunk_type,
                    Body::Slice(&data[c.data_offset..chunks.position()]),
                )
            }),
        })
    }

    /// Both cursors scan headers. Only the helper reads ReplayData bodies,
    /// and only the main cursor reads all other required bodies. The sender
    /// stops on its first error or when the borrower stops listening.
    fn prefetch(
        mut self,
        replay: &Replay<'_>,
        tx: &SyncSender<Decompressed>,
    ) -> Result<(), CliError> {
        while let Some((kind, body)) = self.next()? {
            if kind != ChunkType::ReplayData {
                body.skip()?;
                continue;
            }
            // A fresh allocation keeps untouched output pages nonresident.
            // Recycling two complete buffers raised peak RSS in validation.
            let mut plain = Vec::new();
            let unused = body.inflate(replay, &mut plain)?;
            if tx.send(Ok((plain, unused))).is_err() {
                break;
            }
        }
        Ok(())
    }

    /// All three paths process headers and deliver errors in file order.
    /// A rendezvous keeps the helper at most one decoded chunk ahead. The
    /// receiver must drop inside the scope even on consumer failure.
    fn walk(
        self,
        ahead: Option<Self>,
        replay: &Replay<'_>,
        checkpoints: bool,
        progress: &mut dyn FnMut(u64, u64) -> Result<(), CliError>,
        on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError> {
        let Some(ahead) = ahead else {
            return self.deliver(replay, checkpoints, progress, on_chunk, None);
        };
        thread::scope(|scope| {
            let (tx, rx) = sync_channel(0);
            thread::Builder::new().spawn_scoped(scope, move || {
                if let Err(error) = ahead.prefetch(replay, &tx) {
                    let _ = tx.send(Err(error));
                }
            })?;
            self.deliver(
                replay,
                checkpoints,
                progress,
                on_chunk,
                Some(&|| {
                    rx.recv().unwrap_or_else(|_| {
                        Err(CliError::Usage("the decompression thread stopped".into()))
                    })
                }),
            )
        })
    }

    fn deliver(
        mut self,
        replay: &Replay<'_>,
        checkpoints: bool,
        progress: &mut dyn FnMut(u64, u64) -> Result<(), CliError>,
        on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
        prefetched: Option<&dyn Fn() -> Decompressed>,
    ) -> Result<u64, CliError> {
        let mut unknown = 0;
        let mut buf = Vec::new();
        while let Some((kind, body)) = self.next()? {
            match kind {
                ChunkType::ReplayData => {
                    if let Some(next) = prefetched {
                        body.skip()?;
                        let (plain, unused) = next()?;
                        on_chunk(Chunk::ReplayData(&plain, unused))?;
                    } else {
                        let unused = body.inflate(replay, &mut buf)?;
                        on_chunk(Chunk::ReplayData(&buf, unused))?;
                    }
                }
                ChunkType::Event => on_chunk(Chunk::Event(body.read(&mut buf)?))?,
                ChunkType::Checkpoint if checkpoints => {
                    on_chunk(Chunk::Checkpoint(body.read(&mut buf)?))?
                }
                ChunkType::Checkpoint => {
                    body.skip()?;
                    on_chunk(Chunk::Checkpoint(&[]))?;
                }
                ChunkType::Unknown(_) => {
                    body.skip()?;
                    unknown += 1;
                }
                ChunkType::Header => body.skip()?,
            }
            if let Self::File(file) = &self {
                progress(file.position, file.len)?;
            }
        }
        Ok(unknown)
    }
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
    use vrf_testkit::replay::replay_data;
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
        std::fs::write(&path, &data).unwrap();
        for (slice, serial) in [(true, true), (true, false), (false, true), (false, false)] {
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
            let unknown = match (slice, serial) {
                (true, true) => walk_slice_serial(&data, &replay, &mut check),
                (true, false) => for_each_chunk(&data, &replay, &mut check),
                (false, _) => input.walk(&replay, true, serial, &mut |_, _| Ok(()), &mut check),
            }
            .unwrap();
            assert_eq!((unknown, index), (0, 5));
        }
    }
}
