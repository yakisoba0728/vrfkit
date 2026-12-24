//! File-backed ReplayData chunks. Only the current codec input needs buffering.

use std::io::{self, BufReader, Read};

use super::{
    OODLE_HEADER_BYTES, REPLAY_DATA_PROLOGUE_BYTES, archive_sizes, inflate_into, parse_meta,
    plaintext_size, shrink_retained,
};
use crate::{ContainerError, ContainerReadError, MAX_ENCODED_CHUNK_SIZE};

/// Read one ReplayData payload, starting at Time1 and bounded by the chunk
/// header's validated `size`. Returns the plaintext and the same count of
/// unconsumed bytes as [`crate::decompress_replay_data_with_trailing`].
/// Reads the whole payload, including any unused bytes, without fetching
/// the next header.
///
/// As with [`crate::read_preamble`], callers must supply a stable source. The
/// caller checks that the chunk fits the file before starting its payload.
pub fn read_replay_data(
    reader: impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
) -> Result<(Vec<u8>, usize), ContainerReadError> {
    let mut plain = Vec::new();
    let unread = read_replay_data_into(reader, size, compressed, encrypted, &mut plain)?;
    Ok((plain, unread))
}

/// Read one chunk into reusable storage and return its unused byte count,
/// with the same framing and error handling as [`read_replay_data`]. On
/// success `out` holds exactly the plaintext. Any error clears it, including
/// an I/O failure in the unread tail. Before sizing the output, the reader
/// releases excess capacity retained beyond 16 MiB from a previous chunk.
pub fn read_replay_data_into(
    reader: impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, ContainerReadError> {
    let result = read_into(reader, size, compressed, encrypted, out);
    if result.is_err() {
        out.clear();
    }
    result
}

fn read_into(
    reader: impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
    out: &mut Vec<u8>,
) -> Result<usize, ContainerReadError> {
    if size > MAX_ENCODED_CHUNK_SIZE as usize {
        return Err(ContainerError::InvalidChunkSize {
            size: i32::try_from(size).unwrap_or(i32::MAX),
        }
        .into());
    }
    let mut chunk = reader.take(size as u64);
    let decoded = read_body_into(&mut chunk, size, compressed, encrypted, out);
    if matches!(decoded, Err(ContainerReadError::Io(_))) {
        return decoded;
    }
    // Even a malformed payload originally had to be read in full. Keep a
    // short file or read failure visible, including in the unread tail.
    if chunk.limit() != 0 {
        io::copy(&mut chunk, &mut io::sink())?;
        if chunk.limit() != 0 {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
    }
    decoded
}

fn read_body_into(
    chunk: &mut impl Read,
    size: usize,
    compressed: bool,
    encrypted: bool,
    plain: &mut Vec<u8>,
) -> Result<usize, ContainerReadError> {
    if encrypted {
        return Err(ContainerError::EncryptedNotSupported.into());
    }
    let mut prefix = [0; REPLAY_DATA_PROLOGUE_BYTES + OODLE_HEADER_BYTES];
    let length = if compressed {
        prefix.len()
    } else {
        REPLAY_DATA_PROLOGUE_BYTES
    };
    let header = &mut prefix[..size.min(length)];
    chunk.read_exact(header)?;
    let meta = parse_meta(header, size)?;
    let available = size - REPLAY_DATA_PROLOGUE_BYTES;
    if !compressed {
        let len = plaintext_size(&meta, available)?;
        shrink_retained(plain);
        plain
            .try_reserve_exact(len)
            .map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        plain.resize(len, 0);
        chunk.read_exact(plain.as_mut_slice())?;
        return Ok(meta.trailing_bytes);
    }
    let (compressed_len, plain_len) = archive_sizes(
        &header[REPLAY_DATA_PROLOGUE_BYTES..],
        available,
        meta.size_in_bytes,
        Some(meta.memory_size_in_bytes),
        "oodle compressed data",
    )?;
    // Inspect the first block before allocating the output, then replay
    // those bytes to the codec. The outside limit counts what the codec
    // consumes, independently of the buffered reader's read-ahead.
    let mut first = [0; 2];
    let first = &mut first[..compressed_len.min(2)];
    chunk.read_exact(first)?;
    let rest = chunk.take((compressed_len - first.len()) as u64);
    let mut input = CodecInput {
        reader: (&first[..])
            .chain(BufReader::new(rest))
            .take(compressed_len as u64),
        error: None,
    };
    let result = inflate_into(&mut input, first, compressed_len, plain_len, plain);
    if let Some(error) = input.error {
        return Err(error.into());
    }
    result?;
    Ok(meta.trailing_bytes + input.reader.limit() as usize)
}

/// The codec converts an input error into a decode error. Preserve the
/// original I/O failure separately for file-backed callers.
struct CodecInput<R> {
    reader: R,
    error: Option<io::Error>,
}

impl<R: Read> Read for CodecInput<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.reader.read(buf) {
            Err(error) if error.kind() != io::ErrorKind::Interrupted => {
                let kind = error.kind();
                self.error = Some(error);
                Err(kind.into())
            }
            result => result,
        }
    }
}
