#![forbid(unsafe_code)]

//! The beginning of a replay includes its first physical chunk. A complete
//! extent check precedes every decision about the kind of that chunk.

use crate::chunk::HEADER_BYTES;
use crate::metadata::{info_prefix, parse_header};
use crate::{
    ChunkIter, ChunkType, ContainerError as Error, ContainerReadError as ReadError, ReplayHeader,
    ReplayInfo, header, parse_replay_header, parse_replay_info, read_chunk_header,
};
use std::io::{self, Read, Seek, SeekFrom};

/// Limit for the Header chunk buffered on an I/O source.
pub const MAX_HEADER_CHUNK_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Preamble {
    pub info: ReplayInfo,
    pub header: ReplayHeader,
    /// Offset of the next chunk including any unknown header extension bytes.
    pub remaining_offset: usize,
}

impl Preamble {
    pub const fn consumed_bytes(&self) -> usize {
        self.remaining_offset
    }
}

fn require_header(kind: ChunkType) -> Result<(), Error> {
    match kind {
        ChunkType::Header => Ok(()),
        ChunkType::ReplayData => Err(Error::DataBeforeHeader),
        chunk_type => Err(Error::ChunkBeforeHeader { chunk_type }),
    }
}

/// Parse the initial ReplayInfo and Header without copying the input.
pub fn preamble(data: &[u8]) -> Result<Preamble, Error> {
    let (info, info_len) = parse_replay_info(data)?;
    let mut chunks = ChunkIter::new(data, info_len);
    let first = chunks.next_chunk()?.ok_or(Error::MissingHeaderChunk)?;
    require_header(first.chunk_type)?;
    let remaining_offset = chunks.position();
    let header = parse_replay_header(&data[first.data_offset..remaining_offset])?;
    Ok(Preamble {
        info,
        header,
        remaining_offset,
    })
}

/// Read from the current position without seeking or fetching the first
/// byte of the next chunk. This also works on one-byte-at-a-time sources.
pub fn read_preamble(reader: &mut (impl Read + ?Sized)) -> Result<Preamble, ReadError> {
    read_front(reader, None, usize::MAX)
}

/// Rewind a stable, seekable replay and check its Header extent against the
/// reported file length before buffering. The reader ends just past Header.
pub fn read_preamble_seek<R: Read + Seek + ?Sized>(reader: &mut R) -> Result<Preamble, ReadError> {
    read_preamble_seek_with_limit(reader, usize::MAX)
}

/// Like [read_preamble_seek], with an additional caller budget on the Header
/// payload. After checking its extent and kind, report [io::ErrorKind::OutOfMemory]
/// if the payload would exceed the budget. Never read a rejected payload.
/// The format limit [MAX_HEADER_CHUNK_BYTES] still applies.
pub fn read_preamble_seek_with_limit<R: Read + Seek + ?Sized>(
    reader: &mut R,
    max_header_bytes: usize,
) -> Result<Preamble, ReadError> {
    let size = reader.seek(SeekFrom::End(0))?;
    reader.rewind()?;
    read_front(reader, Some(size), max_header_bytes)
}

fn read_front<R: Read + ?Sized>(
    reader: &mut R,
    file_size: Option<u64>,
    max_header_bytes: usize,
) -> Result<Preamble, ReadError> {
    let (info, info_len) = parse_replay_info(&info_prefix(&mut *reader)?)?;
    let (kind, size) = if let Some(total) = file_size {
        read_chunk_header(reader, total.saturating_sub(info_len as u64))?
            .ok_or(Error::MissingHeaderChunk)?
    } else {
        let h = header(reader)?.ok_or(Error::MissingHeaderChunk)?;
        (h.chunk_type, h.size())
    };

    if kind == ChunkType::Header && size > max_header_bytes {
        return Err(io::Error::from(io::ErrorKind::OutOfMemory).into());
    }

    // Without a file length, verify invalid/oversized extents by counting
    // bytes only. Never size a buffer from an untrusted, oversized header.
    let mut payload = Vec::new();
    let rejected = kind != ChunkType::Header || size > MAX_HEADER_CHUNK_BYTES;
    let mut body = reader.take(size as u64);
    let available = if rejected {
        if file_size.is_none() {
            io::copy(&mut body, &mut io::sink())? as usize
        } else {
            size
        }
    } else {
        if file_size.is_some() {
            payload
                .try_reserve_exact(size)
                .map_err(|err| io::Error::new(io::ErrorKind::OutOfMemory, err))?;
        }
        body.read_to_end(&mut payload)?
    };
    if available != size {
        return Err(Error::Truncated {
            context: if file_size.is_some() {
                "header chunk payload"
            } else {
                "chunk payload"
            },
            needed: size,
            available,
        }
        .into());
    }
    require_header(kind)?;
    if size > MAX_HEADER_CHUNK_BYTES {
        return Err(Error::CountOverflow {
            field: "header chunk bytes",
            count: size as i32,
            max: MAX_HEADER_CHUNK_BYTES as i32,
        }
        .into());
    }
    let header = parse_header(std::borrow::Cow::Owned(payload))?;
    // Both terms are bounded by the info limits and MAX_HEADER_CHUNK_BYTES.
    Ok(Preamble {
        info,
        header,
        remaining_offset: info_len + HEADER_BYTES + size,
    })
}
