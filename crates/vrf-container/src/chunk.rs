#![forbid(unsafe_code)]

//! Physical chunk traversal. All extents count bytes from a chunk header,
//! including unknown kinds. Decoding budgets only apply to decoded bodies.

use crate::{ContainerError as Error, ContainerReadError as ReadError, wire::word};
use std::io::{self, Read};

pub(crate) const HEADER_BYTES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChunkType {
    Header,
    ReplayData,
    Checkpoint,
    Event,
    Unknown(u32),
}

impl ChunkType {
    pub const fn from_raw(raw: u32) -> Self {
        match raw {
            0 => Self::Header,
            1 => Self::ReplayData,
            2 => Self::Checkpoint,
            3 => Self::Event,
            n => Self::Unknown(n),
        }
    }

    pub const fn to_raw(self) -> u32 {
        match self {
            Self::Header => 0,
            Self::ReplayData => 1,
            Self::Checkpoint => 2,
            Self::Event => 3,
            Self::Unknown(n) => n,
        }
    }
}

/// A forward-only header. The size excludes the eight-byte header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChunkHeader {
    pub chunk_type: ChunkType,
    pub size_in_bytes: i32,
}

impl ChunkHeader {
    fn parse(bytes: &[u8]) -> Result<Self, Error> {
        let size = word(bytes, 4) as i32;
        if size < 0 {
            return Err(Error::InvalidChunkSize { size });
        }
        Ok(Self {
            chunk_type: ChunkType::from_raw(word(bytes, 0)),
            size_in_bytes: size,
        })
    }

    pub const fn size(self) -> usize {
        self.size_in_bytes as usize
    }

    fn checked(self, available: u64) -> Result<Self, Error> {
        if self.size() as u64 > available {
            return Err(Error::Truncated {
                context: "chunk payload",
                needed: self.size(),
                available: available as usize,
            });
        }
        Ok(self)
    }
}

fn short_header(available: usize) -> Error {
    Error::Truncated {
        context: "chunk header",
        needed: HEADER_BYTES,
        available,
    }
}

/// Read a single header, stopping at the payload. EOF at the first byte is
/// a clean end. A partial header is a structural truncation.
pub fn header(reader: &mut (impl Read + ?Sized)) -> Result<Option<ChunkHeader>, ReadError> {
    let mut bytes = [0; HEADER_BYTES];
    let mut used = 0;
    while used < bytes.len() {
        match reader.read(&mut bytes[used..]) {
            Ok(0) if used == 0 => return Ok(None),
            Ok(0) => return Err(short_header(used).into()),
            Ok(n) if n <= bytes.len() - used => used += n,
            Ok(_) => return Err(io::Error::from(io::ErrorKind::InvalidData).into()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Ok(Some(ChunkHeader::parse(&bytes)?))
}

/// As [header], validating the payload against a known remaining extent
/// (including this header) without reading any body bytes.
pub fn read_chunk_header<R: Read + ?Sized>(
    reader: &mut R,
    remaining: u64,
) -> Result<Option<(ChunkType, usize)>, ReadError> {
    if remaining == 0 {
        return Ok(None);
    }
    let available = remaining
        .checked_sub(HEADER_BYTES as u64)
        .ok_or_else(|| short_header(remaining as usize))?;
    let mut bytes = [0; HEADER_BYTES];
    reader.read_exact(&mut bytes)?;
    let h = ChunkHeader::parse(&bytes)?.checked(available)?;
    Ok(Some((h.chunk_type, h.size())))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawChunk {
    pub chunk_type: ChunkType,
    pub size_in_bytes: i32,
    /// Absolute offset in the input slice, immediately past the header.
    pub data_offset: usize,
}

impl RawChunk {
    /// Safely borrow this range even if supplied a different input.
    pub fn payload(self, data: &[u8]) -> Option<&[u8]> {
        let size = usize::try_from(self.size_in_bytes).ok()?;
        data.get(self.data_offset..)?.get(..size)
    }
}

/// Zero-copy iteration from an absolute byte offset. A structural error
/// terminates iterator traversal while preserving the failing offset.
#[derive(Debug)]
pub struct ChunkIter<'a> {
    bytes: &'a [u8],
    offset: usize,
    failed: bool,
}

impl<'a> ChunkIter<'a> {
    pub const fn new(data: &'a [u8], offset: usize) -> Self {
        Self {
            bytes: data,
            offset,
            failed: false,
        }
    }

    pub const fn position(&self) -> usize {
        self.offset
    }

    pub const fn at_end(&self) -> bool {
        self.offset >= self.bytes.len()
    }

    pub fn next_chunk(&mut self) -> Result<Option<RawChunk>, Error> {
        if self.at_end() {
            return Ok(None);
        }
        let tail = &self.bytes[self.offset..];
        if tail.len() < HEADER_BYTES {
            return Err(short_header(tail.len()));
        }
        let h = ChunkHeader::parse(tail)?.checked((tail.len() - HEADER_BYTES) as u64)?;
        let data_offset = self.offset + HEADER_BYTES;
        self.offset = data_offset + h.size();
        Ok(Some(RawChunk {
            data_offset,
            chunk_type: h.chunk_type,
            size_in_bytes: h.size_in_bytes,
        }))
    }
}

impl Iterator for ChunkIter<'_> {
    type Item = Result<RawChunk, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let item = self.next_chunk();
        self.failed = item.is_err();
        item.transpose()
    }
}

impl std::iter::FusedIterator for ChunkIter<'_> {}

/// A forward-only source whose Read implementation exposes just the current
/// chunk body. Calling [Self::next_chunk] drains the rest of that body before
/// reading another header, including for unknown types.
pub struct ChunkReader<R> {
    input: R,
    remaining: Option<u64>,
    pos: u64,
    body_left: usize,
}

impl<R: Read> ChunkReader<R> {
    pub fn new(input: R) -> Self {
        Self {
            input,
            remaining: None,
            pos: 0,
            body_left: 0,
        }
    }

    /// Limit traversal to a known extent, starting at the current position.
    pub fn with_remaining(input: R, remaining: u64) -> Self {
        Self {
            remaining: Some(remaining),
            ..Self::new(input)
        }
    }

    /// Bytes consumed since this reader was constructed.
    pub const fn position(&self) -> u64 {
        self.pos
    }

    pub const fn body_remaining(&self) -> usize {
        self.body_left
    }

    pub fn into_inner(self) -> R {
        self.input
    }

    pub fn next_chunk(&mut self) -> Result<Option<ChunkHeader>, ReadError> {
        if self.body_left > 0 {
            io::copy(self, &mut io::sink())?;
        }
        let next = match self.remaining {
            Some(n) => {
                read_chunk_header(&mut self.input, n)?.map(|(chunk_type, size)| ChunkHeader {
                    chunk_type,
                    size_in_bytes: size as i32,
                })
            }
            None => header(&mut self.input)?,
        };
        if let Some(h) = next {
            self.consume(HEADER_BYTES)?;
            self.body_left = h.size();
        }
        Ok(next)
    }

    fn consume(&mut self, n: usize) -> io::Result<()> {
        self.pos = self
            .pos
            .checked_add(n as u64)
            .ok_or(io::ErrorKind::InvalidData)?;
        if let Some(left) = &mut self.remaining {
            *left = left
                .checked_sub(n as u64)
                .ok_or(io::ErrorKind::InvalidData)?;
        }
        Ok(())
    }
}

impl<R: Read> Read for ChunkReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let request = self.body_left.min(buf.len());
        if request == 0 {
            return Ok(0);
        }
        let n = self.input.read(&mut buf[..request])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if n > request {
            return Err(io::ErrorKind::InvalidData.into());
        }
        self.consume(n)?;
        self.body_left -= n;
        Ok(n)
    }
}
