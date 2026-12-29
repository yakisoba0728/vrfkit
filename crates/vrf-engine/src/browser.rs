#![forbid(unsafe_code)]

//! Serial, bounded main-stream traversal for synchronous browser workers.
//! Per-projection budgets (players, samples and output) belong to the viewer.
//! No read request to the caller exceeds [MAX_WINDOW_BYTES].

use crate::source::{Checked, ReadSeek, Source, reserve, seek_to};
use crate::walk::{Job, Target};
use crate::{
    CheckpointMode, Fault, ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary,
    ReplayVisitor,
};
use std::io::{self, Read, Seek, SeekFrom};
use vrf_container::{
    ChunkType, ContainerError, InflateContext, Preamble, inflate_reader, parse_replay_data_meta,
    parse_replay_info, preamble, read_chunk_header,
};

const MIB: usize = 1 << 20;
pub const MAX_INPUT_BYTES: u32 = 64 << 20;
pub const MAX_WINDOW_BYTES: usize = 256 << 10;
const MAX_DATA: usize = 32 * MIB;
const MAX_HEADER: usize = MIB;
const MAX_EVENT: usize = MIB;

fn exhausted() -> io::Error {
    io::ErrorKind::OutOfMemory.into()
}

fn add(total: &mut usize, extra: usize, limit: usize) -> io::Result<()> {
    *total = total
        .checked_add(extra)
        .filter(|&n| n <= limit)
        .ok_or_else(exhausted)?;
    Ok(())
}

#[derive(Default)]
pub(crate) struct Budget {
    headers: usize,
    events: usize,
    plain: usize,
}

impl Budget {
    pub fn header(&mut self, kind: ChunkType, size: usize) -> io::Result<()> {
        add(&mut self.headers, 1, 65_536)?;
        match kind {
            ChunkType::Event if size > MAX_EVENT => Err(exhausted()),
            ChunkType::Event => add(&mut self.events, size, 16 * MIB),
            ChunkType::ReplayData if size > MAX_DATA => Err(exhausted()),
            _ => Ok(()),
        }
    }

    pub fn inflate(
        &mut self,
        input: &mut dyn ReadSeek,
        size: usize,
        context: InflateContext,
        out: &mut Vec<u8>,
    ) -> Result<usize, Fault> {
        let mut words = [0; 16];
        let prefix = &mut words[..size.min(16)];
        input.read_exact(prefix)?;
        let declared = parse_replay_data_meta(prefix)?.memory_size_in_bytes as usize;
        if declared > MAX_DATA {
            return Err(exhausted().into());
        }
        add(&mut self.plain, declared, 512 * MIB)?;
        // Replay the inspected bytes exactly once. A second window request
        // must never be able to change the size admitted above.
        let data = (&*prefix).chain(input);
        Ok(inflate_reader(data, size, context, out)?.trailing_bytes)
    }
}

struct Window<R> {
    reader: Checked<R>,
    total: u64,
}

impl<R: Read> Read for Window<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let n = bytes.len().min(MAX_WINDOW_BYTES);
        self.reader.read(&mut bytes[..n])
    }
}

impl<R: Seek> Seek for Window<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let offset = self.reader.seek(pos)?;
        if offset > self.total || (pos == SeekFrom::End(0) && offset != self.total) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(offset)
    }
}

impl<R: Read + Seek> Window<R> {
    fn metadata(&mut self) -> Result<Preamble, Fault> {
        self.seek(SeekFrom::End(0))?;
        self.rewind()?;
        // Largest accepted ReplayInfo, including all versions, name and key.
        const INFO: u64 = 12 + 1024 * 20 + 16 + 65536 + 24 + 4096;
        let mut bytes = Vec::new();
        let read_len = INFO.min(self.total);
        self.by_ref().take(read_len).read_to_end(&mut bytes)?;
        let (_, offset) = parse_replay_info(&bytes)?;
        seek_to(self, offset as u64)?;
        let (kind, size) = read_chunk_header(self, self.total - offset as u64)?
            .ok_or(ContainerError::MissingHeaderChunk)?;
        match kind {
            ChunkType::Header => {}
            ChunkType::ReplayData => return Err(ContainerError::DataBeforeHeader.into()),
            chunk_type => return Err(ContainerError::ChunkBeforeHeader { chunk_type }.into()),
        }
        if size > MAX_HEADER {
            return Err(exhausted().into());
        }
        bytes.truncate(offset);
        bytes.extend_from_slice(&kind.to_raw().to_le_bytes());
        bytes.extend_from_slice(&(size as u32).to_le_bytes());
        reserve(&mut bytes, offset + 8 + size)?;
        self.read_exact(&mut bytes[offset + 8..])?;
        let metadata = preamble(&bytes)?;
        if metadata.info.encrypted {
            return Err(ContainerError::EncryptedNotSupported.into());
        }
        Ok(metadata)
    }
}

impl ReplayReader {
    /// One traversal, with checked absolute progress after each physical
    /// chunk or once at EOF on a preamble-only input. Always skips snapshots.
    pub fn read_browser<R: Read + Seek, V: ReplayVisitor>(
        &self,
        reader: R,
        total: u32,
        visitor: &mut V,
        mut progress: impl FnMut(u32) -> Result<(), V::Error>,
    ) -> Result<ReplaySummary, ReadError<V::Error>> {
        if total > MAX_INPUT_BYTES {
            return Err(ReadError::InputLimit {
                limit: crate::ByteLimit(MAX_INPUT_BYTES as usize),
            });
        }
        let mut window = Window {
            reader: Checked(reader),
            total: u64::from(total),
        };
        let metadata = window.metadata()?;
        let input = Source::window(&mut window, total.into(), metadata.remaining_offset as u64);
        let options = self.options().with_checkpoints(CheckpointMode::Skip);
        let job = Job::new(metadata, input, options);
        Ok(job
            .run(Target::Reader(visitor), &mut |pos, _| progress(pos as u32))?
            .summary())
    }
}

/// Closure adapter for viewer passes. All callback errors keep their value.
pub fn read<R: Read + Seek, E>(
    input: &mut R,
    total: u32,
    options: ReadOptions,
    mut consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    progress: impl FnMut(u32) -> Result<(), E>,
) -> Result<ReplaySummary, ReadError<E>> {
    ReplayReader::new(options).read_browser(input, total, &mut consumer, progress)
}
