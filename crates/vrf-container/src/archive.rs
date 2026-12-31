#![forbid(unsafe_code)]

//! Archive envelopes and exact output accounting. All public input paths
//! make their decisions from the same bounded prefix before touching a body.

use crate::wire::word;
use crate::{ContainerError as Error, ContainerReadError as ReadError};
use std::io::{self, Read};
use std::ops::Range;

#[cfg(feature = "oodle")]
mod seek;
#[cfg(feature = "oodle")]
pub use seek::{inflate_seek, inflate_seek_with_policy};

const META: usize = 16;
const SIZES: usize = 8;
const MAX_RETAINED: usize = 16 << 20;
pub const MAX_CHUNK_SIZE: i32 = 256 << 20;
pub const MAX_ENCODED_CHUNK_SIZE: i32 = MAX_CHUNK_SIZE;

/// Choose how a compressed run may follow stored or fill blocks.
/// Both modes validate the entire stream before entering the codec.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MermaidPolicy {
    /// Use only fully checked blocks in this archive as dictionary history
    /// when the wire omits a reset. This is the replay-compatible default.
    #[default]
    CheckedHistory,
    /// Require an explicit reset bit when compression resumes.
    StrictReset,
}

/// A ReplayData input includes its 16-byte metadata. A checkpoint input
/// begins at the exact archive range returned by the checkpoint parser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InflateContext {
    ReplayData { compressed: bool, encrypted: bool },
    Checkpoint { compressed: bool, encrypted: bool },
}

impl InflateContext {
    pub const fn replay_data(compressed: bool, encrypted: bool) -> Self {
        Self::ReplayData {
            compressed,
            encrypted,
        }
    }

    pub const fn checkpoint(compressed: bool, encrypted: bool) -> Self {
        Self::Checkpoint {
            compressed,
            encrypted,
        }
    }

    fn compressed(self) -> bool {
        match self {
            Self::ReplayData { compressed, .. } | Self::Checkpoint { compressed, .. } => compressed,
        }
    }

    fn encrypted(self) -> bool {
        match self {
            Self::ReplayData { encrypted, .. } | Self::Checkpoint { encrypted, .. } => encrypted,
        }
    }

    fn offset(self) -> usize {
        match self {
            Self::ReplayData { .. } => META,
            Self::Checkpoint { .. } => 0,
        }
    }

    fn prefix(self) -> usize {
        self.offset() + if self.compressed() { SIZES } else { 0 }
    }
}

/// Counts refer to the supplied body. On success consumed + trailing equals
/// its length, even when an I/O source has been drained to the next header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Inflated {
    pub consumed_bytes: usize,
    pub trailing_bytes: usize,
    pub decoded_bytes: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayDataMeta {
    pub time1: u32,
    pub time2: u32,
    pub size_in_bytes: i32,
    pub memory_size_in_bytes: i32,
    pub trailing_bytes: usize,
}

/// Interpret the prologue in isolation. Negative or truncated encoded sizes
/// have zero trailing bytes and are diagnosed when reading the body.
pub fn parse_replay_data_meta(body: &[u8]) -> Result<ReplayDataMeta, Error> {
    metadata(body, body.len())
}

fn metadata(prefix: &[u8], total: usize) -> Result<ReplayDataMeta, Error> {
    if prefix.len() < META {
        return Err(Error::Truncated {
            context: "replay data meta",
            needed: META,
            available: prefix.len(),
        });
    }
    let size_in_bytes = word(prefix, 8) as i32;
    let memory_size_in_bytes = word(prefix, 12) as i32;
    checked_size(memory_size_in_bytes)?;
    let trailing_bytes =
        usize::try_from(size_in_bytes).map_or(0, |size| (total - META).saturating_sub(size));
    Ok(ReplayDataMeta {
        time1: word(prefix, 0),
        time2: word(prefix, 4),
        size_in_bytes,
        memory_size_in_bytes,
        trailing_bytes,
    })
}

fn checked_size(size: i32) -> Result<usize, Error> {
    if !(0..=MAX_CHUNK_SIZE).contains(&size) {
        return Err(Error::InvalidMemorySize { size });
    }
    Ok(size as usize)
}

struct Frame {
    input: Range<usize>,
    output: usize,
    compressed: bool,
}

impl Frame {
    /// The prologue and archive header must agree independently of the
    /// bytes that may follow the declared archive inside the outer chunk.
    fn parse(prefix: &[u8], total: usize, context: InflateContext) -> Result<Self, Error> {
        if context.encrypted() {
            return Err(Error::EncryptedNotSupported);
        }
        let start = context.offset();
        let (declared, expected, label) = match context {
            InflateContext::ReplayData { .. } => {
                let meta = metadata(prefix, total)?;
                (
                    meta.size_in_bytes,
                    Some(meta.memory_size_in_bytes),
                    "oodle compressed data",
                )
            }
            // The caller already owns this plaintext extent. I/O readers
            // enforce their encoded body limit separately, before parsing.
            InflateContext::Checkpoint {
                compressed: false, ..
            } => {
                return Ok(Self {
                    input: 0..total,
                    output: total,
                    compressed: false,
                });
            }
            InflateContext::Checkpoint { .. } => {
                let n = i32::try_from(total).map_err(|_| Error::Truncated {
                    context: "checkpoint archive length",
                    needed: total,
                    available: i32::MAX as usize,
                })?;
                (n, None, "checkpoint archive")
            }
        };
        if !context.compressed() {
            if let Some(memory_size) = expected {
                if memory_size != declared {
                    return Err(Error::SizeMismatch {
                        size: declared,
                        memory_size,
                    });
                }
            }
            let output = checked_size(declared)?;
            let available = total - start;
            if output > available {
                return Err(Error::Truncated {
                    context: "uncompressed replay data",
                    needed: output,
                    available,
                });
            }
            return Ok(Self {
                input: start..start + output,
                output,
                compressed: false,
            });
        }

        if declared < SIZES as i32 {
            return Err(Error::OodleHeaderTooSmall { size: declared });
        }
        let sizes = &prefix[start..];
        if sizes.len() < SIZES {
            return Err(Error::Truncated {
                context: "oodle archive header",
                needed: SIZES,
                available: sizes.len(),
            });
        }
        let decoded = word(sizes, 0) as i32;
        if let Some(memory_size) = expected {
            if decoded != memory_size {
                return Err(Error::OodleDecompressedSizeMismatch {
                    archive_size: decoded,
                    memory_size,
                });
            }
        }
        let output = checked_size(decoded)?;
        let encoded = word(sizes, 4) as i32;
        let expected = declared - SIZES as i32;
        if encoded != expected {
            return Err(Error::OodleCompressedSizeMismatch {
                archive_size: encoded,
                expected,
            });
        }
        let first = start + SIZES;
        let available = total - first;
        let needed = encoded as usize;
        if needed > available {
            return Err(Error::Truncated {
                context: label,
                needed,
                available,
            });
        }
        Ok(Self {
            input: first..first + needed,
            output,
            compressed: true,
        })
    }

    fn finish(&self, total: usize, unread: usize, actual: usize) -> Result<Inflated, Error> {
        if self.output != actual {
            return Err(Error::OodleOutputSizeMismatch {
                expected: self.output,
                actual,
            });
        }
        let consumed_bytes = self.input.end - unread;
        Ok(Inflated {
            consumed_bytes,
            trailing_bytes: total - consumed_bytes,
            decoded_bytes: actual,
        })
    }
}

pub(crate) fn trim_retained(out: &mut Vec<u8>) {
    if out.capacity() > MAX_RETAINED {
        *out = Vec::new();
    }
}

fn prepare(out: &mut Vec<u8>, size: usize) -> Result<(), Error> {
    out.clear();
    trim_retained(out);
    reserve_until(out, size)
}

fn read_plain(reader: &mut impl Read, out: &mut Vec<u8>, size: usize) -> io::Result<()> {
    out.clear();
    trim_retained(out);
    out.try_reserve_exact(size)
        .map_err(|_| io::ErrorKind::OutOfMemory)?;
    out.resize(size, 0);
    reader.read_exact(out)
}

fn reserve_until(out: &mut Vec<u8>, size: usize) -> Result<(), Error> {
    out.try_reserve_exact(size - out.len()).map_err(|_| {
        Error::OodleDecompression(format!(
            "cannot reserve {size} bytes for the decompressed chunk"
        ))
    })
}

/// Preserve bytes staged by the reader. Grow only as far as the checked
/// writes require until the entire compressed stream has been validated.
#[cfg(feature = "oodle")]
pub(crate) fn grow_output(out: &mut Vec<u8>, end: usize, limit: usize) -> Result<(), Error> {
    debug_assert!(end <= limit);
    if end > out.capacity() {
        let next = out.capacity().saturating_mul(2).clamp(end, limit);
        reserve_until(out, next)?;
    }
    // The caller overwrites each planned range before using it as history.
    out.resize(end, 0);
    Ok(())
}

/// Decode with [MermaidPolicy::CheckedHistory]. Errors leave the output empty.
pub fn inflate(body: &[u8], context: InflateContext, out: &mut Vec<u8>) -> Result<Inflated, Error> {
    inflate_with_policy(body, context, MermaidPolicy::default(), out)
}

/// Decode a complete body into reusable storage under a chosen dictionary
/// policy. The policy changes neither the archive limits nor tail accounting.
pub fn inflate_with_policy(
    body: &[u8],
    context: InflateContext,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<Inflated, Error> {
    let result = (|| {
        let frame = Frame::parse(body, body.len(), context)?;
        let input = &body[frame.input.clone()];
        let unread = if frame.compressed {
            #[cfg(feature = "oodle")]
            {
                crate::codec::decode(input, frame.output, policy, out)?
            }
            #[cfg(not(feature = "oodle"))]
            {
                let _ = policy;
                return Err(Error::OodleUnsupported {
                    needed: frame.output,
                });
            }
        } else {
            prepare(out, frame.output)?;
            out.extend_from_slice(input);
            0
        };
        frame.finish(body.len(), unread, out.len())
    })();
    result.inspect_err(|_| out.clear())
}

/// Read one previously range-checked body. Consume its entire declared
/// extent, including the tail. A missing tail overrides a structural error
/// and preserves the original I/O failure.
pub fn inflate_reader(
    reader: impl Read,
    size: usize,
    context: InflateContext,
    out: &mut Vec<u8>,
) -> Result<Inflated, ReadError> {
    inflate_reader_with_policy(reader, size, context, MermaidPolicy::default(), out)
}

/// Like [inflate_reader], with an explicit policy for Mermaid dictionary
/// transitions. The reader is bounded to the supplied body length.
pub fn inflate_reader_with_policy(
    reader: impl Read,
    size: usize,
    context: InflateContext,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<Inflated, ReadError> {
    check_body_size(size).inspect_err(|_| out.clear())?;
    let mut body = reader.take(size as u64);
    let result = read_body(&mut body, size, context, policy, out);
    if matches!(result, Err(ReadError::Io(_))) {
        out.clear();
        return result;
    }
    if body.limit() != 0 {
        if let Err(e) = io::copy(&mut body, &mut io::sink()) {
            out.clear();
            return Err(e.into());
        }
        if body.limit() != 0 {
            out.clear();
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
    }
    result.inspect_err(|_| out.clear())
}

fn check_body_size(size: usize) -> Result<(), Error> {
    if size > MAX_ENCODED_CHUNK_SIZE as usize {
        return Err(Error::InvalidChunkSize {
            size: i32::try_from(size).unwrap_or(i32::MAX),
        });
    }
    Ok(())
}

fn read_frame(
    reader: &mut impl Read,
    size: usize,
    context: InflateContext,
) -> Result<Frame, ReadError> {
    if context.encrypted() {
        return Err(Error::EncryptedNotSupported.into());
    }
    let mut header = [0; META + SIZES];
    let prefix = &mut header[..size.min(context.prefix())];
    reader.read_exact(prefix)?;
    Ok(Frame::parse(prefix, size, context)?)
}

fn read_body(
    reader: &mut impl Read,
    size: usize,
    context: InflateContext,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<Inflated, ReadError> {
    let frame = read_frame(reader, size, context)?;
    let unread = if frame.compressed {
        #[cfg(feature = "oodle")]
        {
            crate::codec::decode_reader(reader, frame.input.len(), frame.output, policy, out)?
        }
        #[cfg(not(feature = "oodle"))]
        {
            let _ = policy;
            return Err(Error::OodleUnsupported {
                needed: frame.output,
            }
            .into());
        }
    } else {
        read_plain(reader, out, frame.output)?;
        0
    };
    Ok(frame.finish(size, unread, out.len())?)
}

/// Return every unused input byte. The supplied payload starts at Time1.
pub fn decompress_replay_data_into(
    payload: &[u8],
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, Error> {
    inflate(
        payload,
        InflateContext::replay_data(compressed, encrypted),
        out,
    )
    .map(|done| done.trailing_bytes)
}

pub fn decompress_replay_data_with_trailing(
    payload: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<(Vec<u8>, usize), Error> {
    let mut out = Vec::new();
    let tail = decompress_replay_data_into(payload, compressed, encrypted, &mut out)?;
    Ok((out, tail))
}

pub fn decompress_replay_data(
    payload: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<Vec<u8>, Error> {
    decompress_replay_data_with_trailing(payload, compressed, encrypted).map(|(out, _)| out)
}

pub fn read_replay_data_into(
    reader: impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, ReadError> {
    inflate_reader(
        reader,
        size,
        InflateContext::replay_data(compressed, encrypted),
        out,
    )
    .map(|done| done.trailing_bytes)
}

pub fn read_replay_data(
    reader: impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
) -> Result<(Vec<u8>, usize), ReadError> {
    let mut out = Vec::new();
    let tail = read_replay_data_into(reader, size, compressed, encrypted, &mut out)?;
    Ok((out, tail))
}

/// Supply only the archive slice, without the checkpoint envelope or tail.
pub fn decompress_checkpoint_into(
    archive: &[u8],
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, Error> {
    inflate(
        archive,
        InflateContext::checkpoint(compressed, encrypted),
        out,
    )
    .map(|done| done.trailing_bytes)
}

pub fn decompress_checkpoint_with_trailing(
    archive: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<(Vec<u8>, usize), Error> {
    let mut out = Vec::new();
    let tail = decompress_checkpoint_into(archive, compressed, encrypted, &mut out)?;
    Ok((out, tail))
}

pub fn decompress_checkpoint(
    archive: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<Vec<u8>, Error> {
    decompress_checkpoint_with_trailing(archive, compressed, encrypted).map(|(out, _)| out)
}

pub fn read_checkpoint_into(
    reader: impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, ReadError> {
    inflate_reader(
        reader,
        size,
        InflateContext::checkpoint(compressed, encrypted),
        out,
    )
    .map(|done| done.trailing_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_io_reservation_is_a_budget_error_and_clears_old_output() {
        let mut out = vec![42];
        let error = read_plain(&mut io::empty(), &mut out, usize::MAX).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::OutOfMemory);
        assert!(out.is_empty());
        assert!(matches!(
            reserve_until(&mut out, usize::MAX),
            Err(Error::OodleDecompression(_))
        ));
    }

    #[test]
    fn plaintext_checkpoint_slices_are_limited_by_the_supplied_extent() {
        let cap = MAX_CHUNK_SIZE as usize;
        for size in [cap, cap + 1] {
            let plain = InflateContext::checkpoint(false, false);
            let frame = Frame::parse(&[], size, plain).unwrap();
            assert_eq!(frame.input, 0..size);
            assert_eq!(frame.output, size);
            assert_eq!(check_body_size(size).is_ok(), size <= cap);
            assert!(matches!(
                Frame::parse(&[], size, InflateContext::checkpoint(false, true)),
                Err(Error::EncryptedNotSupported)
            ));
        }
    }
}
