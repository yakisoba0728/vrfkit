//! Checkpoint chunk parser.
//!
//! A Checkpoint chunk is a full-state snapshot at one instant: the server's
//! NetGUID cache, its net-field export map, and one DemoFrame that re-opens
//! every live actor with its complete replicated state. It is not redundant
//! with ReplayData: 6-11% of a checkpoint's RepLayout values differ from what
//! ReplayData carried at the same timestamp, and 1.0-2.2% of its keys were
//! never sent there.
//!
//! The same six-field header as an Event chunk, then an Oodle archive framed
//! like a ReplayData chunk's but with no `MemorySizeInBytes`. The plaintext is
//! `vrf_schema::checkpoint`'s concern.

use std::io::Read;

use vrf_bitio::{BitReader, MAX_ARCHIVE_FSTRING_BYTES};

use crate::error::{ContainerError, ContainerReadError};
use crate::io::{declared_range, le_u32, read_fstring, read_i32, read_u32};

/// A parsed Checkpoint chunk header plus its still-compressed archive.
#[derive(Debug, Clone)]
pub struct CheckpointChunk<'a> {
    /// Checkpoint id, `checkpoint0`, `checkpoint1`, ... in every corpus file.
    pub id: String,
    /// Chunk group, `checkpoint` in every corpus file.
    pub group: String,
    /// Free-form metadata; a 1-based counter in every corpus file.
    pub metadata: String,
    /// Snapshot time in ms: the enclosed DemoFrame's own time in all 4,024 corpus checkpoints.
    pub time1: u32,
    pub time2: u32,
    /// Declared archive size. Validated non-negative and within the chunk.
    pub size_in_bytes: i32,
    /// The Oodle archive, exactly `size_in_bytes` bytes.
    pub archive: &'a [u8],
    /// Bytes after the archive this layout does not account for; 0 in every
    /// measured checkpoint.
    pub trailing_bytes: usize,
}

/// Parse a Checkpoint chunk: the region `data[chunk.data_offset .. + chunk.size_in_bytes]`
/// of a [`RawChunk`](crate::RawChunk) of type
/// [`ChunkType::Checkpoint`](crate::ChunkType::Checkpoint).
///
/// # Errors
///
/// [`ContainerError::FString`] if a string runs past the chunk,
/// [`ContainerError::Truncated`] if another field or the archive does, and
/// [`ContainerError::InvalidCheckpointArchiveSize`] if `SizeInBytes` is negative.
pub fn parse_checkpoint_chunk(payload: &[u8]) -> Result<CheckpointChunk<'_>, ContainerError> {
    parse_checkpoint_chunk_with_id(payload).map_err(|(_, error)| error)
}

/// Like [`parse_checkpoint_chunk`], retaining the wire id on failure.
///
/// # Errors
///
/// Returns the id and the original [`ContainerError`]. Only a failure to
/// read the id itself leaves it absent.
pub fn parse_checkpoint_chunk_with_id(
    payload: &[u8],
) -> Result<CheckpointChunk<'_>, (Option<String>, ContainerError)> {
    let header = parse_header(payload, payload.len())?;
    Ok(CheckpointChunk {
        id: header.id,
        group: header.group,
        metadata: header.metadata,
        time1: header.time1,
        time2: header.time2,
        size_in_bytes: header.archive.len() as i32,
        archive: &payload[header.archive],
        trailing_bytes: header.trailing_bytes,
    })
}

/// The six fields at the start of a checkpoint, without its archive bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct CheckpointHeader {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    /// Byte range relative to the start of the chunk payload. Its length
    /// is the declared archive size, before any decompression.
    pub archive: std::ops::Range<usize>,
    /// Only bytes outside that range following the archive are counted.
    pub trailing_bytes: usize,
}

/// Read the checkpoint header at the current position. Supply the payload
/// size from a previously range-checked [`crate::read_chunk_header`]. On
/// success the source is positioned at the start of the archive. Its
/// declared span must fit `size`, but its bytes are never read or verified.
/// At most three bounded FStrings and six 32-bit words are buffered.
///
/// A structural failure retains the checkpoint id if it could be parsed.
/// A source I/O failure while buffering the prefix has no parsed id.
pub fn read_checkpoint_header_with_id(
    reader: impl Read,
    size: usize,
) -> Result<CheckpointHeader, (Option<String>, ContainerReadError)> {
    let header =
        read_prefix(reader.take(size as u64)).map_err(|e| (None, ContainerReadError::Io(e)))?;
    parse_header(&header, size).map_err(|(id, e)| (id, e.into()))
}

// Only frame the three strings here. Leave validation, including the
// first invalid length or short read, to the ordinary slice parser.
fn read_prefix(mut source: impl Read) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(128);
    for _ in 0..3 {
        let start = bytes.len();
        if source.by_ref().take(4).read_to_end(&mut bytes)? != 4 {
            return Ok(bytes);
        }
        let count = i64::from(le_u32(&bytes, start) as i32);
        let len = if count < 0 { -2 * count } else { count };
        if len > MAX_ARCHIVE_FSTRING_BYTES
            || source.by_ref().take(len as u64).read_to_end(&mut bytes)? != len as usize
        {
            return Ok(bytes);
        }
    }
    source.take(12).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn parse_header(
    bytes: &[u8],
    size: usize,
) -> Result<CheckpointHeader, (Option<String>, ContainerError)> {
    let mut reader = BitReader::new(bytes);
    let mut id = read_fstring(&mut reader, "checkpoint id", MAX_ARCHIVE_FSTRING_BYTES)
        .map_err(|error| (None, error))?;
    parse_body(reader, size, &mut id).map_err(|error| (Some(id), error))
}

// Move the id only after all fallible reads, so either result owns it.
fn parse_body(
    mut reader: BitReader<'_>,
    size: usize,
    id: &mut String,
) -> Result<CheckpointHeader, ContainerError> {
    let group = read_fstring(&mut reader, "checkpoint group", MAX_ARCHIVE_FSTRING_BYTES)?;
    let metadata = read_fstring(
        &mut reader,
        "checkpoint metadata",
        MAX_ARCHIVE_FSTRING_BYTES,
    )?;
    let time1 = read_u32(&mut reader, "checkpoint time1")?;
    let time2 = read_u32(&mut reader, "checkpoint time2")?;
    let bytes = read_i32(&mut reader, "checkpoint archive size")?;
    let archive = declared_range(
        size,
        &reader,
        bytes,
        |size| ContainerError::InvalidCheckpointArchiveSize { size },
        "checkpoint archive",
    )?;
    Ok(CheckpointHeader {
        id: std::mem::take(id),
        group,
        metadata,
        time1,
        time2,
        trailing_bytes: size - archive.end,
        archive,
    })
}

/// Decompress a checkpoint's Oodle archive ([`CheckpointChunk::archive`]),
/// **dropping** the count [`decompress_checkpoint_with_trailing`] returns. With
/// no `MemorySizeInBytes`, the archive's own `decompressed_size` is range-checked
/// before it sizes the allocation. An uncompressed replay returns the archive.
///
/// # Errors
///
/// [`ContainerError::EncryptedNotSupported`] when `encrypted`, and the same
/// Oodle error variants a ReplayData chunk produces.
pub fn decompress_checkpoint(
    archive: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<Vec<u8>, ContainerError> {
    decompress_checkpoint_with_trailing(archive, compressed, encrypted).map(|(plain, _)| plain)
}

/// As [`decompress_checkpoint`], also returning the archive bytes the codec
/// never read (bytes after the archive are [`CheckpointChunk::trailing_bytes`]).
/// 0 in every measured checkpoint.
pub fn decompress_checkpoint_with_trailing(
    archive: &[u8],
    compressed: bool,
    encrypted: bool,
) -> Result<(Vec<u8>, usize), ContainerError> {
    let mut plain = Vec::new();
    let unread = decompress_checkpoint_into(archive, compressed, encrypted, &mut plain)?;
    Ok((plain, unread))
}

/// As [`decompress_checkpoint_with_trailing`], writing the plaintext into
/// `out` so a caller can reuse one buffer across checkpoints. `out` holds
/// exactly the plaintext on success and nothing on error; one that retained
/// more than 16 MiB is shrunk to that before it is sized.
pub fn decompress_checkpoint_into(
    archive: &[u8],
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, ContainerError> {
    if encrypted {
        out.clear();
        return Err(ContainerError::EncryptedNotSupported);
    }
    if !compressed {
        // Every corpus replay is compressed: no framing guess could be checked.
        crate::oodle::shrink_retained(out);
        out.extend_from_slice(archive);
        return Ok(0);
    }
    // A >2 GiB slice is rejected, not truncated by `as i32`.
    let declared_size = match i32::try_from(archive.len()) {
        Ok(size) => size,
        Err(_) => {
            out.clear();
            return Err(ContainerError::Truncated {
                context: "checkpoint archive length",
                needed: archive.len(),
                available: i32::MAX as usize,
            });
        }
    };
    crate::oodle::decompress_oodle_archive_into(
        archive,
        declared_size,
        None,
        "checkpoint archive",
        out,
    )
    .inspect_err(|_| out.clear())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::add_fstring_utf16;

    /// The strings are UTF-16, as every corpus checkpoint string is.
    fn build(archive: &[u8], trailing: usize) -> Vec<u8> {
        let mut out = Vec::new();
        add_fstring_utf16(&mut out, "checkpoint0");
        add_fstring_utf16(&mut out, "checkpoint");
        add_fstring_utf16(&mut out, "1");
        out.extend_from_slice(&47u32.to_le_bytes());
        out.extend_from_slice(&47u32.to_le_bytes());
        out.extend_from_slice(&(archive.len() as i32).to_le_bytes());
        out.extend_from_slice(archive);
        out.extend(core::iter::repeat_n(0u8, trailing));
        out
    }

    #[test]
    fn parses_the_six_header_fields_and_hands_back_the_archive() {
        let chunk = build(&[1, 2, 3, 4, 5], 0);
        let cp = parse_checkpoint_chunk(&chunk).unwrap();
        assert_eq!(cp.id, "checkpoint0");
        assert_eq!(cp.group, "checkpoint");
        assert_eq!(cp.metadata, "1");
        assert_eq!(cp.time1, 47);
        assert_eq!(cp.time2, 47);
        assert_eq!(cp.size_in_bytes, 5);
        assert_eq!(cp.archive, &[1, 2, 3, 4, 5]);
        assert_eq!(cp.trailing_bytes, 0);
    }

    #[test]
    fn a_short_checkpoint_reports_its_id_only_after_the_entire_string() {
        let chunk = build(&[1, 2, 3], 0);
        let mut id = Vec::new();
        add_fstring_utf16(&mut id, "checkpoint0");
        for cut in 0..chunk.len() {
            let prefix = &chunk[..cut];
            let (actual, error) = parse_checkpoint_chunk_with_id(prefix).unwrap_err();
            assert_eq!(
                actual.as_deref(),
                (cut >= id.len()).then_some("checkpoint0")
            );
            assert_eq!(
                error.to_string(),
                parse_checkpoint_chunk(prefix).unwrap_err().to_string()
            );
        }
    }

    /// Zero across the corpus, so this is the only place the branch runs.
    #[test]
    fn trailing_bytes_are_reported_not_discarded() {
        let chunk = build(&[9; 3], 4);
        let cp = parse_checkpoint_chunk(&chunk).unwrap();
        assert_eq!(cp.archive, &[9, 9, 9]);
        assert_eq!(cp.trailing_bytes, 4);
    }

    #[test]
    fn a_negative_archive_size_is_an_error() {
        let mut chunk = build(&[1, 2], 0);
        let size_at = chunk.len() - 2 - 4;
        chunk[size_at..size_at + 4].copy_from_slice(&(-1i32).to_le_bytes());
        assert!(matches!(
            parse_checkpoint_chunk(&chunk),
            Err(ContainerError::InvalidCheckpointArchiveSize { size: -1 })
        ));
    }

    #[test]
    fn an_archive_running_past_the_chunk_is_truncated_not_panicking() {
        let mut chunk = build(&[1, 2], 0);
        let size_at = chunk.len() - 2 - 4;
        chunk[size_at..size_at + 4].copy_from_slice(&4096i32.to_le_bytes());
        assert!(matches!(
            parse_checkpoint_chunk(&chunk),
            Err(ContainerError::Truncated { .. })
        ));
    }

    /// Nothing outside bounds the archive's own output length, so a corrupt
    /// header must not become a huge allocation.
    #[test]
    fn an_out_of_range_decompressed_size_is_rejected() {
        let mut archive = Vec::new();
        archive.extend_from_slice(&i32::MAX.to_le_bytes());
        archive.extend_from_slice(&0i32.to_le_bytes());
        assert!(matches!(
            decompress_checkpoint(&archive, true, false),
            Err(ContainerError::InvalidMemorySize { size }) if size == i32::MAX
        ));
    }

    #[test]
    fn encryption_is_refused_rather_than_guessed() {
        assert!(matches!(
            decompress_checkpoint(&[0; 8], true, true),
            Err(ContainerError::EncryptedNotSupported)
        ));
    }

    #[test]
    fn header_only_reads_match_every_complete_and_truncated_chunk() {
        use std::io::Cursor;
        for payload in [
            build(&[1, 2, 3, 4], 3),
            vrf_testkit::replay::checkpoint(1, &[7, 8, 9], 2),
        ] {
            for end in 0..=payload.len() {
                let mut io = Cursor::new(&payload);
                let result = read_checkpoint_header_with_id(&mut io, end);
                assert!(io.position() <= end as u64);
                match parse_checkpoint_chunk_with_id(&payload[..end]) {
                    Ok(cp) => {
                        let header = result.unwrap();
                        assert_eq!(io.position(), header.archive.start as u64);
                        assert_eq!(&payload[header.archive], cp.archive);
                        assert_eq!(header.trailing_bytes, cp.trailing_bytes);
                        assert_eq!(
                            (header.id, header.group, header.metadata),
                            (cp.id, cp.group, cp.metadata)
                        );
                        assert_eq!((header.time1, header.time2), (cp.time1, cp.time2));
                    }
                    Err((id, e)) => {
                        let (read_id, read_error) = result.unwrap_err();
                        assert_eq!(read_id, id);
                        assert_eq!(read_error.to_string(), e.to_string(), "end={end}");
                    }
                }
            }
        }
    }

    #[test]
    fn invalid_string_lengths_stop_before_buffering_their_body() {
        use std::io::Cursor;
        for n in [i32::MIN, -524_289, 1_048_577, i32::MAX] {
            let mut bytes = n.to_le_bytes().to_vec();
            bytes.extend([1; 64]);
            let mut reader = Cursor::new(&bytes);
            assert!(matches!(
                read_checkpoint_header_with_id(&mut reader, bytes.len()),
                Err((
                    None,
                    ContainerReadError::Container(ContainerError::FString { .. })
                ))
            ));
            assert_eq!(reader.position(), 4);
        }
    }

    #[test]
    fn a_header_can_describe_an_unread_archive_but_never_cross_its_extent() {
        let mut header = vec![0; 20];
        header.extend(i32::MAX.to_le_bytes());
        let size = header.len() + i32::MAX as usize;
        let cp = read_checkpoint_header_with_id(header.as_slice(), size).unwrap();
        assert_eq!(cp.archive, header.len()..size);
        assert_eq!(cp.trailing_bytes, 0);
        assert!(matches!(
            read_checkpoint_header_with_id(header.as_slice(), size - 1),
            Err((
                Some(_),
                ContainerReadError::Container(ContainerError::Truncated {
                    context: "checkpoint archive",
                    ..
                })
            ))
        ));
        header[20..].copy_from_slice(&(-1_i32).to_le_bytes());
        assert!(matches!(
            read_checkpoint_header_with_id(header.as_slice(), size),
            Err((
                Some(_),
                ContainerReadError::Container(ContainerError::InvalidCheckpointArchiveSize {
                    size: -1
                })
            ))
        ));
    }

    #[test]
    fn header_only_io_errors_are_distinct() {
        struct Broken;
        impl Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("test read failure"))
            }
        }
        assert!(matches!(
            read_checkpoint_header_with_id(Broken, 100),
            Err((None, ContainerReadError::Io(_)))
        ));
    }
}
