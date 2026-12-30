#![forbid(unsafe_code)]

//! Checked windows and byte packing. All indexing below is relative to a
//! validated half-open range in the original backing storage.

use crate::{Cursor, Fault};
use std::fmt;

/// A borrowed range of bits. The start can be unaligned and is absolute
/// within [Self::data]. Cloning a span copies only offsets and a slice.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct BitSpan<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) start: u64,
    pub(crate) end: u64,
}

impl fmt::Debug for BitSpan<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitSpan")
            .field("start_bit", &self.start)
            .field("bit_len", &self.bit_len())
            .finish_non_exhaustive()
    }
}

impl<'a, T: AsRef<[u8]> + ?Sized> From<&'a T> for BitSpan<'a> {
    fn from(bytes: &'a T) -> Self {
        Self::from_bytes(bytes.as_ref())
    }
}

impl<'a> BitSpan<'a> {
    pub fn new(data: &'a [u8], start_bit: u64, bit_len: u64) -> Result<Self, Fault> {
        Self::from_bytes(data).slice(start_bit, bit_len)
    }

    pub fn with_bit_len(data: &'a [u8], bit_len: u64) -> Result<Self, Fault> {
        Self::new(data, 0, bit_len)
    }

    pub const fn from_bytes(data: &'a [u8]) -> Self {
        let bytes = data.len() as u64;
        let whole = if bytes > u64::MAX / 8 {
            u64::MAX / 8
        } else {
            bytes
        };
        Self {
            data,
            start: 0,
            end: whole * 8,
        }
    }

    /// The original backing bytes, including bits outside this window.
    pub const fn data(self) -> &'a [u8] {
        self.data
    }

    pub const fn start_bit(self) -> u64 {
        self.start
    }

    pub const fn bit_len(self) -> u64 {
        self.end - self.start
    }

    /// Bytes required for a packed copy with zero padding.
    pub const fn byte_len(self) -> usize {
        self.bit_len().div_ceil(8) as usize
    }

    pub const fn is_empty(self) -> bool {
        self.start == self.end
    }

    /// Offset is relative to this window. No addition takes place until
    /// both values have been checked against the original extent.
    #[inline]
    pub fn slice(self, offset: u64, bit_len: u64) -> Result<Self, Fault> {
        let Some(available) = self.bit_len().checked_sub(offset) else {
            return Err(Fault::InvalidBitLength {
                requested: offset,
                available: self.bit_len(),
            });
        };
        if bit_len > available {
            return Err(Fault::InvalidBitLength {
                requested: bit_len,
                available,
            });
        }
        let start = self.start + offset;
        Ok(Self {
            start,
            end: start + bit_len,
            ..self
        })
    }

    #[inline]
    pub const fn cursor(self) -> Cursor<'a> {
        Cursor::from_span(self)
    }

    /// Borrow directly only when both endpoints are byte-aligned.
    #[inline]
    pub fn as_bytes(self) -> Option<&'a [u8]> {
        if (self.start | self.end) & 7 != 0 {
            return None;
        }
        Some(&self.data[(self.start / 8) as usize..(self.end / 8) as usize])
    }

    pub fn to_vec(self) -> Vec<u8> {
        if let Some(bytes) = self.as_bytes() {
            return bytes.to_vec();
        }
        let mut bytes = vec![0; self.byte_len()];
        self.pack(&mut bytes);
        bytes
    }

    /// Copy the selected bits to the beginning of a buffer. Higher bits of
    /// a partial final byte are cleared. Subsequent bytes stay untouched.
    #[inline]
    pub fn copy_to(self, dst: &mut [u8]) -> Result<(), Fault> {
        check_capacity(dst.len(), self.bit_len())?;
        self.pack(&mut dst[..self.byte_len()]);
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn pack(self, dst: &mut [u8]) {
        debug_assert_eq!(dst.len(), self.byte_len());
        if dst.is_empty() {
            return;
        }
        let base = (self.start / 8) as usize;
        let shift = (self.start & 7) as u32;
        let len = self.bit_len();
        if shift == 0 {
            dst.copy_from_slice(&self.data[base..base + dst.len()]);
            if len & 7 != 0 {
                dst[dst.len() - 1] &= (1 << (len & 7)) - 1;
            }
            return;
        }

        let full = (len / 64) as usize * 8;
        let (words, tail) = dst.split_at_mut(full);
        let end = base + full;
        for (slot, word) in words
            .chunks_exact_mut(8)
            .zip(shifted(&self.data[base..=end], shift))
        {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        if !tail.is_empty() {
            let last = extract(self.data, end, shift, (len & 63) as u32).to_le_bytes();
            copy_tail(tail, &last);
        }
    }

    /// Compare with exactly one canonical packed copy, including its padding.
    #[inline]
    pub fn matches(self, bytes: &[u8]) -> bool {
        if bytes.len() != self.byte_len() {
            return false;
        }
        if bytes.is_empty() {
            return true;
        }
        let src = &self.data[(self.start / 8) as usize..];
        let shift = (self.start & 7) as u32;
        let len = self.bit_len();
        if shift == 0 {
            let n = (len / 8) as usize;
            return src[..n] == bytes[..n]
                && (len & 7 == 0 || src[n] & ((1 << (len & 7)) - 1) == bytes[n]);
        }
        let full = (len / 64) as usize * 8;
        let (words, tail) = bytes.split_at(full);
        let mut diff = 0;
        for (slot, word) in words.chunks_exact(8).zip(shifted(&src[..=full], shift)) {
            diff |= u64::from_le_bytes(slot.try_into().unwrap()) ^ word;
        }
        diff == 0
            && (tail.is_empty()
                || extract(src, full, shift, (len & 63) as u32).to_le_bytes()[..tail.len()]
                    == *tail)
    }
}

// Keep the last one to eight bytes in registers. Matching head and tail
// stores may overlap, but never touch a byte outside the destination.
#[inline(always)]
fn copy_tail(dst: &mut [u8], bytes: &[u8; 8]) {
    let len = dst.len();
    match len {
        1 => dst[0] = bytes[0],
        2..=3 => {
            dst[..2].copy_from_slice(&bytes[..2]);
            dst[len - 2..].copy_from_slice(&bytes[len - 2..len]);
        }
        4..=7 => {
            dst[..4].copy_from_slice(&bytes[..4]);
            dst[len - 4..].copy_from_slice(&bytes[len - 4..len]);
        }
        _ => dst.copy_from_slice(bytes),
    }
}

#[inline]
pub(crate) fn check_capacity(bytes: usize, requested: u64) -> Result<(), Fault> {
    if requested.div_ceil(8) > bytes as u64 {
        Err(Fault::InvalidBitLength {
            requested,
            available: (bytes as u64).saturating_mul(8),
        })
    } else {
        Ok(())
    }
}

// The byte following each full word supplies its missing high bits.
// Overlapping word loads allow the compiler to vectorize the loop.
#[inline]
fn shifted(src: &[u8], shift: u32) -> impl Iterator<Item = u64> {
    src.chunks_exact(8)
        .zip(src[1..].chunks_exact(8))
        .map(move |(a, b)| {
            let first = u64::from_le_bytes(a.try_into().unwrap());
            let second = u64::from_le_bytes(b.try_into().unwrap());
            (first >> shift) | (second << (8 - shift))
        })
}

/// Width is in 1..=64 and the caller checked the bit extent.
#[inline(always)]
pub(crate) fn extract(data: &[u8], byte: usize, shift: u32, width: u32) -> u64 {
    let mask = u64::MAX >> (64 - width);
    let value = if let Some(bytes) = data.get(byte..byte + 9) {
        let lo = u64::from_le_bytes(*bytes.first_chunk().unwrap());
        // Seven bits of alignment leave at least 57 bits of the low
        // word. For narrower fields the high byte drops out entirely.
        let hi = bytes[8] & u8::from(width > 57).wrapping_neg();
        let wide = u128::from(lo) | (u128::from(hi) << 64);
        (wide >> shift) as u64
    } else {
        tail_word(data, byte) >> shift
    };
    value & mask
}

/// Speculative loads can see bits after a subspan. No caller commits them
/// until it has checked the logical window.
#[inline(always)]
pub(crate) fn word(data: &[u8], byte: usize) -> u64 {
    match data.get(byte..byte + 8) {
        Some(bytes) => u64::from_le_bytes(bytes.try_into().unwrap()),
        None => tail_word(data, byte),
    }
}

#[cold]
#[inline(never)]
fn tail_word(data: &[u8], byte: usize) -> u64 {
    let remaining = data.get(byte..).unwrap_or_default();
    if remaining.is_empty() {
        return 0;
    }
    if let Some(last) = data.last_chunk() {
        return u64::from_le_bytes(*last) >> ((8 - remaining.len()) * 8);
    }
    // On short packets the head and tail of the same range can overlap.
    // Their common bytes line up at the same bit positions.
    if let (Some(lo), Some(hi)) = (remaining.first_chunk(), remaining.last_chunk()) {
        u64::from(u32::from_le_bytes(*lo))
            | (u64::from(u32::from_le_bytes(*hi)) << (8 * (remaining.len() - 4)))
    } else if let (Some(lo), Some(hi)) = (remaining.first_chunk(), remaining.last_chunk()) {
        u64::from(u16::from_le_bytes(*lo))
            | (u64::from(u16::from_le_bytes(*hi)) << (8 * (remaining.len() - 2)))
    } else {
        u64::from(remaining[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookahead_is_zero_extended_at_every_physical_tail() {
        let data: Vec<_> = (1..=23).collect();
        for end in 0..=data.len() {
            for start in 0..=end {
                let bytes = &data[start..end.min(start + 8)];
                let mut reference = [0; 8];
                reference[..bytes.len()].copy_from_slice(bytes);
                assert_eq!(word(&data[..end], start).to_le_bytes(), reference);
            }
        }
    }
}
