//! The chunk stream after the replay info. A [`RawChunk`] names a byte range in
//! the caller's buffer, so a consumer can skip whole chunk kinds unread.

use std::io::Read;

use crate::error::{ContainerError, ContainerReadError};
use crate::io::le_u32;

/// Chunk discriminant. Header (0) must be the first chunk; values other than
/// 0-3 are kept in `Unknown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkType {
    /// Raw value 0: the replay header; must be the first chunk.
    Header,
    /// Raw value 1: a block of frames, usually Oodle-compressed.
    ReplayData,
    /// Raw value 2: a full snapshot of replication state.
    Checkpoint,
    /// Raw value 3: a labelled server event.
    Event,
    /// Any other raw value, kept as read.
    Unknown(u32),
}

impl ChunkType {
    /// The kind a raw discriminant names; values other than 0-3 are `Unknown`.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Header,
            1 => Self::ReplayData,
            2 => Self::Checkpoint,
            3 => Self::Event,
            other => Self::Unknown(other),
        }
    }

    /// The raw discriminant, the inverse of [`Self::from_raw`].
    #[must_use]
    pub const fn to_raw(self) -> u32 {
        match self {
            Self::Header => 0,
            Self::ReplayData => 1,
            Self::Checkpoint => 2,
            Self::Event => 3,
            Self::Unknown(v) => v,
        }
    }
}

/// Read a chunk header and validate its payload against a known extent.
///
/// `remaining` is the number of bytes from the start of this header through
/// the end of the input. At zero this returns `Ok(None)` without reading.
/// On success the cursor is at the start of the payload. The caller reads
/// or skips exactly the returned number of bytes before the next header.
///
/// This checks the same wire lengths as [`ChunkIterator`]. It does not
/// allocate a payload or apply any decoding or buffering limits.
pub fn read_chunk_header<R: Read + ?Sized>(
    reader: &mut R,
    remaining: u64,
) -> Result<Option<(ChunkType, usize)>, ContainerReadError> {
    let Some(available) = payload_space(remaining)? else {
        return Ok(None);
    };
    let mut header = [0; 8];
    reader.read_exact(&mut header)?;
    Ok(Some(parse_header(&header, available)?))
}

fn payload_space(remaining: u64) -> Result<Option<u64>, ContainerError> {
    match remaining {
        0 => Ok(None),
        1..=7 => Err(ContainerError::Truncated {
            context: "chunk header",
            needed: 8,
            available: remaining as usize,
        }),
        _ => Ok(Some(remaining - 8)),
    }
}

fn parse_header(bytes: &[u8], available: u64) -> Result<(ChunkType, usize), ContainerError> {
    let size = le_u32(bytes, 4) as i32;
    if size < 0 {
        return Err(ContainerError::InvalidChunkSize { size });
    }
    if size as u64 > available {
        return Err(ContainerError::Truncated {
            context: "chunk payload",
            needed: size as usize,
            // Less than a nonnegative i32, even on a 32-bit host.
            available: available as usize,
        });
    }
    Ok((ChunkType::from_raw(le_u32(bytes, 0)), size as usize))
}

/// A single chunk's type and byte range, without owning its payload.
#[derive(Debug, Clone)]
pub struct RawChunk {
    /// The chunk's kind.
    pub chunk_type: ChunkType,
    /// Declared payload length in bytes, as read: never negative and within
    /// the input.
    pub size_in_bytes: i32,
    /// Offset of the payload in the input slice, past the 8-byte chunk header.
    pub data_offset: usize,
}

/// Lazy iterator over the chunk stream; the caller reads each payload through
/// `RawChunk::data_offset` or skips it.
pub struct ChunkIterator<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ChunkIterator<'a> {
    /// Start at `offset`, the first chunk header after the replay info.
    #[must_use]
    pub const fn new(data: &'a [u8], offset: usize) -> Self {
        Self { data, pos: offset }
    }

    /// Offset in the input of the next chunk header.
    #[must_use]
    pub const fn position(&self) -> usize {
        self.pos
    }

    /// Whether no byte remains after the last chunk read.
    #[must_use]
    pub const fn at_end(&self) -> bool {
        self.pos >= self.data.len()
    }

    /// The next chunk's metadata, advancing past its payload. `Ok(None)` at the
    /// end of the buffer; an error when too few bytes remain for a chunk header
    /// or the declared size runs past the buffer.
    pub fn next_chunk(&mut self) -> Result<Option<RawChunk>, ContainerError> {
        let remaining = self.data.len().saturating_sub(self.pos);
        let Some(available) = payload_space(remaining as u64)? else {
            return Ok(None);
        };
        let (chunk_type, size) = parse_header(&self.data[self.pos..], available)?;
        let chunk = RawChunk {
            chunk_type,
            size_in_bytes: size as i32,
            data_offset: self.pos + 8,
        };
        self.pos = chunk.data_offset + size;
        Ok(Some(chunk))
    }
}
