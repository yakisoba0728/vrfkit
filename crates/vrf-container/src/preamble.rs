//! The replay info and the first (Header) chunk: a caller needs both before one
//! packet, for the compression flag, the build and the DemoFrame sections.

use crate::chunk::{ChunkIterator, ChunkType, read_chunk_header};
use crate::error::ContainerError;
use crate::header::{self, ReplayHeader};
use crate::info::{self, ReplayInfo};
use crate::limits::{
    MAX_CUSTOM_VERSION_COUNT, MAX_ENCRYPTION_KEY_BYTES, MAX_FRIENDLY_NAME_BYTES,
    MAX_HEADER_CHUNK_BYTES,
};

use std::io::{Read, Seek, SeekFrom};

pub use crate::error::ContainerReadError as PreambleReadError;

/// The parsed info and header, and where the chunk stream resumes.
#[derive(Debug)]
#[non_exhaustive]
pub struct Preamble {
    pub info: ReplayInfo,
    pub header: ReplayHeader,
    /// Byte offset of the first chunk after the Header chunk.
    pub remaining_offset: usize,
}

/// The entry point for reading a `.vrf` file.
pub fn parse_preamble(data: &[u8]) -> Result<Preamble, ContainerError> {
    let (replay_info, info_end) = info::parse_replay_info(data)?;

    // Header must be first; see `ContainerError::ChunkBeforeHeader`.
    let mut iter = ChunkIterator::new(data, info_end);
    let chunk = iter
        .next_chunk()?
        .ok_or(ContainerError::MissingHeaderChunk)?;

    require_header(chunk.chunk_type)?;
    let payload = &data[chunk.data_offset..iter.position()];
    Ok(Preamble {
        info: replay_info,
        header: header::parse_replay_header(payload)?,
        remaining_offset: iter.position(),
    })
}

// Check kind only after validating the complete declared extent.
fn require_header(chunk_type: ChunkType) -> Result<(), ContainerError> {
    match chunk_type {
        ChunkType::Header => Ok(()),
        ChunkType::ReplayData => Err(ContainerError::DataBeforeHeader),
        _ => Err(ContainerError::ChunkBeforeHeader { chunk_type }),
    }
}

/// Read a preamble from the beginning of a seekable replay, leaving the cursor
/// immediately after its Header chunk. The existing slice parsers still
/// validate both sections. Only the bounded info prefix and the declared
/// Header payload are buffered; subsequent replay chunks are not retained.
///
/// The source must remain unchanged for the duration of the read. This does
/// not provide a snapshot of a concurrently modified file.
///
/// # Errors
///
/// As [`parse_preamble`], plus I/O failures and a source shorter than the
/// length it reported. A Header chunk over 16 MiB is refused as
/// [`ContainerError::CountOverflow`], which [`parse_preamble`] accepts.
pub fn read_preamble<R: Read + Seek>(reader: &mut R) -> Result<Preamble, PreambleReadError> {
    let file_len = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    // Fixed info fields, every permitted custom version, the largest friendly
    // name and encryption key. Read at most this prefix to reuse the exact
    // parser, including its error precedence, without buffering the replay.
    const MAX_INFO_BYTES: u64 = 12
        + MAX_CUSTOM_VERSION_COUNT as u64 * 20
        + 12
        + 4
        + MAX_FRIENDLY_NAME_BYTES as u64
        + 4
        + 8
        + 4
        + 4
        + 4
        + MAX_ENCRYPTION_KEY_BYTES as u64;
    let mut prefix = Vec::new();
    reader
        .by_ref()
        .take(MAX_INFO_BYTES)
        .read_to_end(&mut prefix)?;
    let (info, info_end) = info::parse_replay_info(&prefix)?;
    drop(prefix);

    reader.seek(SeekFrom::Start(info_end as u64))?;
    let available = file_len.saturating_sub(info_end as u64);
    let (kind, size) =
        read_chunk_header(reader, available)?.ok_or(ContainerError::MissingHeaderChunk)?;
    require_header(kind)?;
    if size as u64 > MAX_HEADER_CHUNK_BYTES {
        return Err(ContainerError::CountOverflow {
            field: "header chunk bytes",
            count: size as i32,
            max: MAX_HEADER_CHUNK_BYTES as i32,
        }
        .into());
    }
    // Grown as bytes arrive, never sized from the declared length first: a
    // source shorter than it claims fails with what it actually held.
    let mut payload = Vec::new();
    reader
        .by_ref()
        .take(size as u64)
        .read_to_end(&mut payload)?;
    if payload.len() != size {
        return Err(ContainerError::Truncated {
            context: "header chunk payload",
            needed: size,
            available: payload.len(),
        }
        .into());
    }
    let header = header::parse_replay_header(&payload)?;
    let remaining_offset = info_end
        .checked_add(8)
        .and_then(|at| at.checked_add(size))
        .ok_or_else(|| std::io::Error::other("preamble offset exceeds the addressable range"))?;
    Ok(Preamble {
        info,
        header,
        remaining_offset,
    })
}
