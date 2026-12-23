//! File-backed chunk sources shared by the Reader and CLI decode passes.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

use vrf_container::{
    ChunkType, ContainerError, MAX_ENCODED_CHUNK_SIZE, Preamble, PreambleReadError,
    decompress_replay_data_into, read_preamble,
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

impl FileInput {
    pub fn open(path: &Path) -> Result<(Preamble, Self), CliError> {
        let mut file = open_input(path)?;
        let len = file.metadata().map_err(|error| io_at(path, error))?.len();
        let preamble = read_preamble(&mut file).map_err(|error| match error {
            PreambleReadError::Io(error) => CliError::Io(error),
            PreambleReadError::Container(error) => CliError::Container(error),
        })?;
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
            main.skip_payload()?;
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
    let mut encoded = Vec::new();
    loop {
        let next = (|| {
            while let Some((kind, size)) = ahead.next_header()? {
                if kind == ChunkType::ReplayData {
                    ahead.read_payload(size, &mut encoded)?;
                    let mut plain = Vec::new();
                    let unread =
                        decompress_replay_data_into(&encoded, compressed, encrypted, &mut plain)?;
                    return Ok(Some((plain, unread)));
                }
                ahead.skip_payload()?;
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
        if let (
            Prefetched::Inline {
                compressed,
                encrypted,
            },
            ChunkType::ReplayData,
        ) = (&replay_data, kind)
        {
            main.read_payload(size, &mut payload)?;
            // A buffer per chunk, not one kept: a retained one stays as large as
            // the largest chunk while a smaller one is handled.
            let mut plain = Vec::new();
            let unread =
                decompress_replay_data_into(&payload, *compressed, *encrypted, &mut plain)?;
            on_chunk(Chunk::ReplayData(&plain, unread))?;
            progress(main.position, main.len)?;
            continue;
        }
        if kind == ChunkType::Event || (checkpoints && kind == ChunkType::Checkpoint) {
            main.read_payload(size, &mut payload)?;
            on_chunk(if kind == ChunkType::Event {
                Chunk::Event(&payload)
            } else {
                Chunk::Checkpoint(&payload)
            })?;
            progress(main.position, main.len)?;
            continue;
        }
        main.skip_payload()?;
        match kind {
            ChunkType::ReplayData => {
                let Prefetched::Helper { chunks } = &replay_data else {
                    unreachable!("an inline walk decompresses ReplayData above");
                };
                let (plain, unread) = chunks.recv().map_err(|_| {
                    CliError::Usage("the decompression thread stopped".to_owned())
                })??;
                on_chunk(Chunk::ReplayData(&plain, unread))?;
            }
            // Main-only callers count snapshots without buffering.
            ChunkType::Checkpoint => on_chunk(Chunk::Checkpoint(&[]))?,
            ChunkType::Unknown(_) => unknown += 1,
            ChunkType::Header => {}
            ChunkType::Event => unreachable!(),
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
                chunks.read_payload(size, &mut payload)?;
                on_checkpoint(&payload)?;
            } else {
                chunks.skip_payload()?;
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
        if available == 0 {
            if self.file.metadata()?.len() != self.len {
                return Err(std::io::Error::other("replay length changed while reading").into());
            }
            return Ok(None);
        }
        if available < 8 {
            return Err(ContainerError::Truncated {
                context: "chunk header",
                needed: 8,
                available: usize::try_from(available).unwrap_or(usize::MAX),
            }
            .into());
        }
        let mut header = [0; 8];
        self.file.read_exact(&mut header)?;
        let kind = ChunkType::from_raw(u32::from_le_bytes(header[..4].try_into().unwrap()));
        let size = i32::from_le_bytes(header[4..].try_into().unwrap());
        if size < 0 {
            return Err(ContainerError::InvalidChunkSize { size }.into());
        }
        let available = available - 8;
        if size as u64 > available {
            return Err(ContainerError::Truncated {
                context: "chunk payload",
                needed: size as usize,
                available: usize::try_from(available).unwrap_or(usize::MAX),
            }
            .into());
        }
        self.position += 8 + size as u64;
        Ok(Some((kind, size as usize)))
    }

    /// Read the `size`-byte body the last header declared into `buf`, which
    /// is resized and reused without zeroing initialized bytes. Only bodies
    /// that are buffered are bounded:
    /// a skipped one is seeked over and costs no memory, which keeps the
    /// errors of a walk identical to the slice path's. The bound and the
    /// reservation are checked before any byte is read, so a crafted header
    /// on a large file is an error, not a multi-gigabyte allocation.
    fn read_payload(&mut self, size: usize, buf: &mut Vec<u8>) -> Result<(), CliError> {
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
        } else {
            buf.truncate(size);
        }
        if let Err(error) = self.file.read_exact(&mut buf[..size]) {
            buf.clear();
            return Err(error.into());
        }
        Ok(())
    }

    fn skip_payload(&mut self) -> Result<(), CliError> {
        self.file.seek(SeekFrom::Start(self.position))?;
        Ok(())
    }
}
