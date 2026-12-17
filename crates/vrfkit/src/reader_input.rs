//! File-backed chunk sources shared by the Reader and CLI decode passes.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc::sync_channel;
use std::thread;

use vrf_container::{
    ChunkType, ContainerError, Preamble, PreambleReadError, decompress_replay_data_with_trailing,
    read_preamble,
};

use crate::error::{CliError, io_at, open_input};
use crate::pass::{Chunk, Replay};

pub(crate) struct FileInput {
    main: FileChunks,
    ahead: FileChunks,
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

impl FileInput {
    pub fn open(path: &Path) -> Result<(Preamble, Self), CliError> {
        let mut file = open_input(path)?;
        let len = file.metadata().map_err(|error| io_at(path, error))?.len();
        let preamble = read_preamble(&mut file).map_err(|error| match error {
            PreambleReadError::Io(error) => CliError::Io(error),
            PreambleReadError::Container(error) => CliError::Container(error),
        })?;
        let position = preamble.remaining_offset as u64;
        // try_clone shares the OS file position on some platforms. A second
        // read-only handle gives the prefetcher an independent cursor; the
        // documented input contract excludes concurrent file replacement.
        let mut ahead = File::open(path).map_err(|error| io_at(path, error))?;
        if ahead.metadata()?.len() != len {
            return Err(std::io::Error::other("replay length changed while opening").into());
        }
        ahead.seek(SeekFrom::Start(position))?;
        Ok((
            preamble,
            Self {
                main: FileChunks {
                    file,
                    len,
                    position,
                },
                ahead: FileChunks {
                    file: ahead,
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
    pub fn checkpoints(&self, path: &Path) -> Result<CheckpointInput, CliError> {
        let mut file = File::open(path).map_err(|error| io_at(path, error))?;
        if file.metadata()?.len() != self.main.len {
            return Err(std::io::Error::other("replay length changed while opening").into());
        }
        file.seek(SeekFrom::Start(self.main.position))?;
        Ok(CheckpointInput(FileChunks {
            file,
            len: self.main.len,
            position: self.main.position,
        }))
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
        let Self { mut main, ahead } = self;
        // The prefetch cursor has no ReplayData to read ahead of.
        drop(ahead);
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

    pub(crate) fn walk(
        self,
        replay: &Replay<'_>,
        checkpoints: bool,
        serial: bool,
        progress: &mut dyn FnMut(u64, u64) -> Result<(), CliError>,
        on_chunk: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    ) -> Result<u64, CliError> {
        let (compressed, encrypted) = (replay.compressed, replay.encrypted);
        let Self {
            mut main,
            mut ahead,
        } = self;
        thread::scope(|scope| {
            // Like the slice path, both cursors scan small chunk headers, but
            // each payload is read by one cursor only. A helper serving Event
            // chunks on this rendezvous would stop looking ahead at every
            // event, serializing decompression with the packet decode pass.
            let (tx, rx) = sync_channel(0);
            if !serial {
                scope.spawn(move || {
                    let mut encoded = Vec::new();
                    loop {
                        let next = (|| {
                            while let Some((kind, size)) = ahead.next_header()? {
                                if kind == ChunkType::ReplayData {
                                    encoded.resize(size, 0);
                                    ahead.file.read_exact(&mut encoded)?;
                                    return Ok(Some(decompress_replay_data_with_trailing(
                                        &encoded, compressed, encrypted,
                                    )?));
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
                });
            }
            let mut unknown = 0;
            let mut payload = Vec::new();
            while let Some((kind, size)) = main.next_header()? {
                if serial && kind == ChunkType::ReplayData {
                    payload.resize(size, 0);
                    main.file.read_exact(&mut payload)?;
                    let (plain, unread) =
                        decompress_replay_data_with_trailing(&payload, compressed, encrypted)?;
                    on_chunk(Chunk::ReplayData(plain, unread))?;
                    progress(main.position, main.len)?;
                    continue;
                }
                if kind == ChunkType::Event || (checkpoints && kind == ChunkType::Checkpoint) {
                    payload.resize(size, 0);
                    main.file.read_exact(&mut payload)?;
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
                        let (plain, unread) = rx.recv().map_err(|_| {
                            CliError::Usage("the decompression thread stopped".to_owned())
                        })??;
                        on_chunk(Chunk::ReplayData(plain, unread))?;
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
        })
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
                payload.resize(size, 0);
                chunks.file.read_exact(&mut payload)?;
                on_checkpoint(&payload)?;
            } else {
                chunks.skip_payload()?;
            }
        }
        Ok(())
    }
}

impl FileChunks {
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
                available: available as usize,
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
                available: available as usize,
            }
            .into());
        }
        self.position += 8 + size as u64;
        Ok(Some((kind, size as usize)))
    }

    fn skip_payload(&mut self) -> Result<(), CliError> {
        self.file.seek(SeekFrom::Start(self.position))?;
        Ok(())
    }
}
