//! Oodle archive framing for ReplayData and checkpoint tests.
//!
//! A [Mermaid] holds just the encoded stream. Call [Mermaid::archive]
//! to prepend both signed sizes. The decoded size stays explicit so a test
//! can vary the last block's extent independently of the actual bytes.
#![forbid(unsafe_code)]

use crate::{add_blob, add_i32, size};

pub const BLOCK: usize = 256 * 1024;
const SUB_BLOCK: usize = BLOCK / 2;

/// Generic Oodle envelope. Encoded data can also use a non-Mermaid codec.
pub fn archive(decoded_size: usize, encoded: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + encoded.len());
    add_i32(&mut out, size(decoded_size));
    add_blob(&mut out, encoded);
    out
}

/// Split a plaintext archive at every 256 KiB boundary, including a short
/// final block. Empty input has no block header.
pub fn stored_archive(plain: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(stored_len(plain.len()));
    write_stored(&mut out, plain);
    out
}

pub(crate) fn stored_len(len: usize) -> usize {
    8 + len + 2 * len.div_ceil(BLOCK)
}

pub(crate) fn write_stored(out: &mut Vec<u8>, plain: &[u8]) {
    let len = stored_len(plain.len());
    add_i32(out, size(plain.len()));
    add_i32(out, size(len - 8));
    out.reserve(len - 8);
    for block in plain.chunks(BLOCK) {
        out.extend([header(true) | 0x40, 10]);
        out.extend_from_slice(block);
    }
}

/// Appendable Mermaid blocks, including intentionally malformed ones.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Mermaid {
    pub bytes: Vec<u8>,
}

impl Mermaid {
    pub fn new() -> Self {
        Self::default()
    }

    /// A two-byte header followed immediately by the literal block.
    pub fn stored(&mut self, plain: &[u8], reset: bool) -> &mut Self {
        assert!((1..=BLOCK).contains(&plain.len()));
        self.raw(&[header(reset) | 0x40, 10]).raw(plain)
    }

    /// A three-byte quantum header followed by exactly the supplied bytes.
    /// A payload the size of the output block exercises equal-length storage.
    pub fn quantum(&mut self, encoded: &[u8], reset: bool) -> &mut Self {
        assert!((1..BLOCK).contains(&encoded.len()));
        self.custom([header(reset), 10], (encoded.len() - 1) as u32, encoded)
    }

    /// A special fill quantum. Its output length comes from the archive.
    pub fn fill(&mut self, byte: u8, reset: bool) -> &mut Self {
        self.custom([header(reset), 10], 0x07_ffff, &[byte])
    }

    /// A compressed quantum producing a constant byte via RLE entropy
    /// chunks. This enters the codec and can appear in a continuous run.
    /// The encoded length must be less than the output.
    pub fn rle(&mut self, len: usize, value: u8, reset: bool) -> &mut Self {
        assert!((7..=BLOCK).contains(&len));
        let mut encoded = Vec::new();
        let mut remaining = len;
        while remaining != 0 {
            let n = remaining.min(SUB_BLOCK);
            if n == 1 {
                // A one-byte final sub-block only admits literals.
                encoded.extend([0, 0, 1, value]);
            } else {
                // Type 3, 18-bit output size minus one, 18-bit input size.
                let word = (3u64 << 36) | (((n - 1) as u64) << 18) | 1;
                encoded.extend_from_slice(&word.to_be_bytes()[3..]);
                encoded.push(value);
            }
            remaining -= n;
        }
        self.quantum(&encoded, reset)
    }

    /// End a compressed run with a single LZ match into the prior block.
    /// This needs the previous dictionary, so decoding just this block fails.
    /// One near match can cover 91 bytes up to one full 64 KiB segment.
    pub fn copy_previous(&mut self, len: usize, distance: u16) -> &mut Self {
        assert!((91..=65536).contains(&len) && distance != 0);
        let mut data = vec![0x88, 0, 0]; // LZ mode 1, byte count patched below
        data.extend([0, 0, 0]); // no literals
        data.extend([0, 0, 1, 1]); // one extended near-match command
        data.extend(1u16.to_le_bytes());
        data.extend(distance.to_le_bytes());
        data.extend([0, 0, 0]); // no far offsets
        let excess = len - 91;
        if excess <= 251 {
            data.push(excess as u8);
        } else {
            data.push(252 + (excess % 4) as u8);
            data.extend((((excess - 252) / 4) as u16).to_le_bytes());
        }
        data[2] = (data.len() - 3) as u8;
        self.quantum(&data, false)
    }

    /// Supply a block header, a raw 24-bit big-endian quantum word and
    /// arbitrary bytes. No length or codec checks are applied.
    pub fn custom(&mut self, block: [u8; 2], word: u32, data: &[u8]) -> &mut Self {
        assert!(word < 1 << 24);
        self.raw(&block).raw(&word.to_be_bytes()[1..]).raw(data)
    }

    /// Append exact bytes for cut headers, surplus input or mixed codecs.
    pub fn raw(&mut self, data: &[u8]) -> &mut Self {
        self.bytes.extend_from_slice(data);
        self
    }

    pub fn archive(&self, decoded_size: usize) -> Vec<u8> {
        archive(decoded_size, &self.bytes)
    }
}

fn header(reset: bool) -> u8 {
    if reset { 0x8c } else { 0x0c }
}

/// Regression case for unread bytes inside the archive size using Kraken.
/// Keep the historical single header for an empty output. In this case
/// the decoder counts the two header bytes as unread as well.
pub fn archive_with_unread_input(plain: &[u8], unread: usize) -> Vec<u8> {
    let blocks = plain.len().div_ceil(BLOCK).max(1);
    let encoded = (plain.len() + 2 * blocks)
        .checked_add(unread)
        .expect("archive size overflow");
    let mut out = Vec::new();
    add_i32(&mut out, size(plain.len()));
    add_i32(&mut out, size(encoded));
    out.reserve(encoded);
    for index in 0..blocks {
        out.extend([0x4c, 6]);
        let start = index * BLOCK;
        out.extend_from_slice(&plain[start..(start + BLOCK).min(plain.len())]);
    }
    out.extend(std::iter::repeat_n(0xab, unread));
    out
}

/// The historic short Mermaid LZ table. The vendored reader rejects it.
pub fn archive_that_panics_the_codec() -> Vec<u8> {
    Mermaid::new()
        .quantum(&[0x88, 0, 5, 0, 0, 0, 0, 0], false)
        .archive(64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_headers_for_the_three_storage_forms() {
        let mut stream = Mermaid::new();
        stream
            .stored(&[1], true)
            .quantum(&[2, 3, 4], false)
            .fill(5, true);
        assert_eq!(
            stream.bytes,
            [
                0xcc, 10, 1, 12, 10, 0, 0, 2, 2, 3, 4, 0x8c, 10, 7, 255, 255, 5
            ]
        );
        assert_eq!(stored_archive(&[]), [0; 8]);
    }

    #[test]
    fn entropy_chunks_are_bounded_separately() {
        let mut stream = Mermaid::new();
        stream.rle(SUB_BLOCK + 1, 9, false);
        assert_eq!(
            stream.bytes,
            [12, 10, 0, 0, 9, 0x37, 255, 252, 0, 1, 9, 0, 0, 1, 9]
        );
    }
}
