//! ReplayData chunk framing and Oodle archive decompression.
//!
//! A ReplayData chunk states its output length twice, as `MemorySizeInBytes` in
//! its 16-byte prologue and in the archive header, and the two must agree. A
//! Checkpoint archive has only the header's, which is why
//! `decompress_oodle_archive_into` takes the expected length as an `Option`.

mod reader;

pub use reader::{read_replay_data, read_replay_data_into};

use crate::error::ContainerError;
use crate::io::le_u32;
use crate::limits::MAX_CHUNK_SIZE;
use std::io::Read;

/// Parsed metadata from a ReplayData chunk's inner framing.
#[derive(Debug, Clone)]
pub struct ReplayDataMeta {
    /// Chunk start time in ms; chunks are contiguous and the last `time2` is the
    /// info's `length_in_ms`.
    pub time1: u32,
    /// Chunk end time in ms.
    pub time2: u32,
    /// On-disk (compressed) size.
    pub size_in_bytes: i32,
    /// Decompressed size.
    pub memory_size_in_bytes: i32,
    /// Payload bytes past the declared archive (`payload.len() - 16 - SizeInBytes`,
    /// floored at 0; a larger `SizeInBytes` is truncation). `compressed_size` is
    /// pinned to `SizeInBytes - 8`, so this one count covers the archive too.
    pub trailing_bytes: usize,
}

/// Bytes of ReplayData prologue ahead of the archive: two u32 then two i32.
const REPLAY_DATA_PROLOGUE_BYTES: usize = 16;

/// Bytes of Oodle archive header: decompressed size then compressed size.
const OODLE_HEADER_BYTES: usize = 8;

/// Parse the inner framing of a ReplayData chunk payload: the region
/// `data[chunk.data_offset .. + chunk.size_in_bytes]` of a [`RawChunk`](crate::RawChunk)
/// of type [`ChunkType::ReplayData`](crate::ChunkType::ReplayData).
///
/// | Offset | Type | Field |
/// |--------|------|-------|
/// | 0 | u32 | Time1 |
/// | 4 | u32 | Time2 |
/// | 8 | i32 | SizeInBytes (compressed payload) |
/// | 12 | i32 | MemorySizeInBytes (decompressed) |
/// | 16 | [u8] | compressed data |
pub fn parse_replay_data_meta(payload: &[u8]) -> Result<ReplayDataMeta, ContainerError> {
    parse_meta(payload, payload.len())
}

fn parse_meta(payload: &[u8], payload_size: usize) -> Result<ReplayDataMeta, ContainerError> {
    if payload.len() < REPLAY_DATA_PROLOGUE_BYTES {
        return Err(ContainerError::Truncated {
            context: "replay data meta",
            needed: REPLAY_DATA_PROLOGUE_BYTES,
            available: payload.len(),
        });
    }
    let time1 = le_u32(payload, 0);
    let time2 = le_u32(payload, 4);
    let size_in_bytes = le_u32(payload, 8) as i32;
    let memory_size_in_bytes = le_u32(payload, 12) as i32;

    if !(0..=MAX_CHUNK_SIZE).contains(&memory_size_in_bytes) {
        return Err(ContainerError::InvalidMemorySize {
            size: memory_size_in_bytes,
        });
    }

    // A negative `size_in_bytes` yields zero: the decompressor rejects it, and
    // calling the whole payload "trailing" would be a second wrong answer.
    let available = payload_size - REPLAY_DATA_PROLOGUE_BYTES;
    let trailing_bytes =
        usize::try_from(size_in_bytes).map_or(0, |declared| available.saturating_sub(declared));

    Ok(ReplayDataMeta {
        time1,
        time2,
        size_in_bytes,
        memory_size_in_bytes,
        trailing_bytes,
    })
}

/// Decompress a ReplayData chunk payload (from Time1 on). `compressed` is the
/// preamble's `ReplayInfo::compressed`: without it the data is returned as-is,
/// after checking `SizeInBytes == MemorySizeInBytes`; with it the data is an
/// Oodle archive:
///
/// | Offset (relative to data start) | Type | Field |
/// |---|---|---|
/// | 0 | i32 | decompressed_size (must == MemorySizeInBytes) |
/// | 4 | i32 | compressed_size (must == SizeInBytes - 8) |
/// | 8 | [u8] | Oodle-compressed bytes |
///
/// This form **drops** the count [`decompress_replay_data_with_trailing`]
/// returns, the payload bytes no reader consumed; expected 0, but a caller
/// that ignores it cannot notice a framing change.
pub fn decompress_replay_data(
    payload: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<Vec<u8>, ContainerError> {
    decompress_replay_data_with_trailing(payload, compressed, encrypted).map(|(plain, _)| plain)
}

/// As [`decompress_replay_data`], also returning the payload bytes no reader
/// consumed: [`ReplayDataMeta::trailing_bytes`] plus the archive bytes the
/// codec never read. Both 0 in every measured ReplayData archive.
pub fn decompress_replay_data_with_trailing(
    payload: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<(Vec<u8>, usize), ContainerError> {
    let mut plain = Vec::new();
    let unread = decompress_replay_data_into(payload, compressed, encrypted, &mut plain)?;
    Ok((plain, unread))
}

/// As [`decompress_replay_data_with_trailing`], writing the plaintext into
/// `out` instead of a new `Vec` so a caller can reuse one buffer across
/// chunks. `out` is cleared first and holds exactly the plaintext on success
/// and nothing on error. A buffer retaining more than 16 MiB from an earlier
/// call is shrunk to that before this call sizes it, so a single large chunk
/// is not kept alive by the buffer's owner.
pub fn decompress_replay_data_into(
    payload: &[u8],
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, ContainerError> {
    out.clear();
    if encrypted {
        return Err(ContainerError::EncryptedNotSupported);
    }

    let meta = parse_replay_data_meta(payload)?;
    let data_bytes = &payload[REPLAY_DATA_PROLOGUE_BYTES..];

    if !compressed {
        let size = plaintext_size(&meta, data_bytes.len())?;
        shrink_retained(out);
        out.extend_from_slice(&data_bytes[..size]);
        return Ok(meta.trailing_bytes);
    }

    let unread = decompress_oodle_archive_into(
        data_bytes,
        meta.size_in_bytes,
        Some(meta.memory_size_in_bytes),
        "oodle compressed data",
        out,
    )?;
    Ok(meta.trailing_bytes + unread)
}

fn plaintext_size(meta: &ReplayDataMeta, available: usize) -> Result<usize, ContainerError> {
    if meta.size_in_bytes != meta.memory_size_in_bytes {
        return Err(ContainerError::SizeMismatch {
            size: meta.size_in_bytes,
            memory_size: meta.memory_size_in_bytes,
        });
    }
    let size = meta.size_in_bytes as usize;
    if available < size {
        return Err(ContainerError::Truncated {
            context: "uncompressed replay data",
            needed: size,
            available,
        });
    }
    Ok(size)
}

/// Most capacity a reused output buffer keeps from one call to the next.
const MAX_RETAINED_CAPACITY: usize = 16 * 1024 * 1024;

/// Empty `out`, dropping capacity past [`MAX_RETAINED_CAPACITY`].
pub(crate) fn shrink_retained(out: &mut Vec<u8>) {
    out.clear();
    if out.capacity() > MAX_RETAINED_CAPACITY {
        out.shrink_to(MAX_RETAINED_CAPACITY);
    }
}

/// Decompress one Oodle archive (layout on [`decompress_replay_data`]) into
/// `out`, which is empty on error and holds exactly the plaintext on success,
/// and return the count of archive bytes the codec never read.
/// `declared_size` includes the 8-byte header; `expected_decompressed` is
/// `MemorySizeInBytes` for ReplayData and `None` for a checkpoint.
pub(crate) fn decompress_oodle_archive_into(
    archive: &[u8],
    declared_size: i32,
    expected_decompressed: Option<i32>,
    context: &'static str,
    out: &mut Vec<u8>,
) -> Result<usize, ContainerError> {
    let result = decompress_oodle_archive_into_inner(
        archive,
        declared_size,
        expected_decompressed,
        context,
        out,
    );
    if result.is_err() {
        out.clear();
    }
    result
}

fn decompress_oodle_archive_into_inner(
    archive: &[u8],
    declared_size: i32,
    expected_decompressed: Option<i32>,
    context: &'static str,
    out: &mut Vec<u8>,
) -> Result<usize, ContainerError> {
    let (compressed_size, decompressed_size) = archive_sizes(
        archive,
        archive.len(),
        declared_size,
        expected_decompressed,
        context,
    )?;
    let input = &archive[OODLE_HEADER_BYTES..][..compressed_size];
    let mut unread = input;
    inflate_into(&mut unread, input, compressed_size, decompressed_size, out)?;
    Ok(unread.len())
}

/// Validate both archive lengths before reading or allocating their contents.
/// A streaming caller supplies just the header plus the known archive extent.
fn archive_sizes(
    archive: &[u8],
    available: usize,
    declared_size: i32,
    expected_decompressed: Option<i32>,
    context: &'static str,
) -> Result<(usize, usize), ContainerError> {
    if declared_size < OODLE_HEADER_BYTES as i32 {
        return Err(ContainerError::OodleHeaderTooSmall {
            size: declared_size,
        });
    }
    if archive.len() < OODLE_HEADER_BYTES {
        return Err(ContainerError::Truncated {
            context: "oodle archive header",
            needed: OODLE_HEADER_BYTES,
            available: archive.len(),
        });
    }

    let decompressed_size = le_u32(archive, 0) as i32;
    let compressed_size = le_u32(archive, 4) as i32;

    if let Some(expected) = expected_decompressed {
        if decompressed_size != expected {
            return Err(ContainerError::OodleDecompressedSizeMismatch {
                archive_size: decompressed_size,
                memory_size: expected,
            });
        }
    } else if !(0..=MAX_CHUNK_SIZE).contains(&decompressed_size) {
        // Nothing outside the archive bounds this allocation.
        return Err(ContainerError::InvalidMemorySize {
            size: decompressed_size,
        });
    }

    let expected_compressed_size = declared_size - OODLE_HEADER_BYTES as i32;
    if compressed_size != expected_compressed_size {
        return Err(ContainerError::OodleCompressedSizeMismatch {
            archive_size: compressed_size,
            expected: expected_compressed_size,
        });
    }

    // Trailing bytes are counted by the caller, outside the codec input.
    let available = available - OODLE_HEADER_BYTES;
    if available < compressed_size as usize {
        return Err(ContainerError::Truncated {
            context,
            needed: compressed_size as usize,
            available,
        });
    }
    Ok((compressed_size as usize, decompressed_size as usize))
}

/// Run the Oodle codec over `input`, filling `out` with exactly
/// `decompressed_size` bytes and advancing `input` by the bytes consumed.
///
/// The framing is checked before `out` is sized: every 256 KiB of output
/// starts with a 2-byte block header the codec must read, so an input shorter
/// than that, or opening with a header no decoder accepts, cannot produce
/// `decompressed_size` bytes and is refused without allocating it. The
/// reservation is fallible, so a size the allocator cannot provide is an
/// error rather than an abort.
///
/// The codec panics on some malformed streams (asserts, `unwrap`, slice
/// indexing; a single flipped byte in a real archive is enough), so the call
/// runs inside `catch_unwind` and a panic becomes
/// [`ContainerError::OodleDecompression`]. The panic hook is left alone: the
/// process-global hook belongs to the application, so the default one still
/// prints the codec's panic message to stderr before the error is returned.
/// Under `panic = "abort"` there is nothing to catch and the process exits.
/// `out` is the caller's, so it is asserted unwind-safe and emptied on every
/// error: a half-written buffer is never observable.
#[cfg(feature = "oodle")]
fn inflate_into(
    input: &mut impl Read,
    header: &[u8],
    compressed_size: usize,
    decompressed_size: usize,
    out: &mut Vec<u8>,
) -> Result<(), ContainerError> {
    check_block_framing(header, compressed_size, decompressed_size)?;
    if out.capacity() > MAX_RETAINED_CAPACITY {
        *out = Vec::new();
    }
    zero_into(out, decompressed_size)?;
    let result = catch_codec_panic(std::panic::AssertUnwindSafe(|| {
        inflate_unguarded(input, out)
    }));
    if result.is_err() {
        out.clear();
    }
    result
}

/// Make `out` exactly `size` bytes, or fail if the allocator cannot provide
/// them. The codec overwrites every byte on success, and [`inflate_into`]
/// clears `out` on error, so a reused buffer keeps its initialized length:
/// only newly grown bytes are zeroed, not the whole checkpoint again.
///
/// Otherwise a fresh zeroed allocation replaces it, which the OS serves as
/// untouched pages that become resident only as the codec fills them;
/// `resize` would instead touch all of them up front, and with a
/// decompression thread running one chunk ahead that raised the peak resident
/// size of `validate` on a 48 MB replay from 31 to 39 MiB. The reservation is
/// probed first because `vec!` aborts where `try_reserve_exact` reports.
#[cfg(feature = "oodle")]
fn zero_into(out: &mut Vec<u8>, size: usize) -> Result<(), ContainerError> {
    if out.capacity() >= size {
        if out.len() >= size {
            out.truncate(size);
        } else {
            out.resize(size, 0);
        }
        return Ok(());
    }
    // The old buffer goes first: holding both would put two chunks resident.
    *out = Vec::new();
    let mut probe = Vec::<u8>::new();
    probe.try_reserve_exact(size).map_err(|_| {
        ContainerError::OodleDecompression(format!(
            "cannot reserve {size} bytes for the decompressed chunk"
        ))
    })?;
    drop(probe);
    *out = vec![0u8; size];
    Ok(())
}

/// Smallest input that can hold `decompressed_size` output bytes, and a first
/// block header `oozextract` accepts (`b1 & 0xF == 0xC`, bits 4-5 clear;
/// `b2 & 0x7F` one of the five decoder types).
#[cfg(feature = "oodle")]
fn check_block_framing(
    header: &[u8],
    compressed_size: usize,
    decompressed_size: usize,
) -> Result<(), ContainerError> {
    /// Output bytes per block header.
    const BLOCK_BYTES: usize = 0x40000;
    if decompressed_size == 0 {
        return Ok(());
    }
    let needed = decompressed_size.div_ceil(BLOCK_BYTES).saturating_mul(2);
    if compressed_size < needed {
        return Err(ContainerError::OodleDecompression(format!(
            "{} compressed bytes cannot hold {decompressed_size} decompressed bytes",
            compressed_size
        )));
    }
    let (b1, b2) = (header[0], header[1]);
    let decoder_known = matches!(b2 & 0x7F, 0x5 | 0x6 | 0xA | 0xB | 0xC);
    if b1 & 0xF != 0xC || (b1 >> 4) & 3 != 0 || !decoder_known {
        return Err(ContainerError::OodleDecompression(format!(
            "invalid block header {:04X}",
            u16::from_le_bytes([b1, b2])
        )));
    }
    Ok(())
}

/// The panic boundary of [`inflate_into`], separate so a test can drive a closure
/// that is known to panic: whether a given corrupt stream makes the codec
/// panic or return `Err` is the codec's choice and may change between versions.
#[cfg(feature = "oodle")]
pub(crate) fn catch_codec_panic<T>(
    decode: impl FnOnce() -> Result<T, ContainerError> + std::panic::UnwindSafe,
) -> Result<T, ContainerError> {
    match std::panic::catch_unwind(decode) {
        Ok(result) => result,
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_owned());
            Err(ContainerError::OodleDecompression(format!(
                "decoder panicked: {message}"
            )))
        }
    }
}

#[cfg(feature = "oodle")]
fn inflate_unguarded(input: &mut impl Read, output: &mut [u8]) -> Result<(), ContainerError> {
    // A fresh Extractor per archive: it keeps bitknit/lzna state across calls
    // unless a block sets `restart_decoder`, so a reused one would turn a loud
    // "Bitknit uninitialized" into a silent decode against the previous archive.
    let mut extractor = oozextract::Extractor::new();
    // Count unconsumed bytes on the input reader after this call. The
    // codec may stop as soon as the declared output is full.
    let n = extractor
        .read(input, output)
        .map_err(|e| ContainerError::OodleDecompression(format!("{e:?}")))?;

    if n != output.len() {
        return Err(ContainerError::OodleOutputSizeMismatch {
            expected: output.len(),
            actual: n,
        });
    }

    Ok(())
}

/// Stand-in when the `oodle` feature is off; see [`ContainerError::OodleUnsupported`].
#[cfg(not(feature = "oodle"))]
fn inflate_into(
    input: &mut impl Read,
    header: &[u8],
    compressed_size: usize,
    decompressed_size: usize,
    out: &mut Vec<u8>,
) -> Result<(), ContainerError> {
    let _ = (input, header, compressed_size, out);
    Err(ContainerError::OodleUnsupported {
        needed: decompressed_size,
    })
}
