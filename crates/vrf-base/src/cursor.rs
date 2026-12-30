#![forbid(unsafe_code)]

//! LSB-first reads. The cursor keeps the physical position so that a
//! nested read costs the same as a top-level one.

use crate::span::{check_capacity, extract, word};
use crate::{BitSpan, Fault};

/// A position inside one checked bit range. Clones are independent lookaheads.
#[derive(Clone, Debug)]
pub struct Cursor<'a> {
    pub(crate) span: BitSpan<'a>,
    pub(crate) at: u64,
}

impl<'a> Cursor<'a> {
    /// Start at the beginning of an entire byte slice or a bounded [BitSpan].
    #[inline]
    pub fn new(input: impl Into<BitSpan<'a>>) -> Self {
        Self::from_span(input.into())
    }

    #[inline]
    pub const fn from_span(span: BitSpan<'a>) -> Self {
        Self {
            at: span.start,
            span,
        }
    }

    #[inline]
    pub fn with_bit_len(data: &'a [u8], bit_len: u64) -> Result<Self, Fault> {
        Ok(BitSpan::with_bit_len(data, bit_len)?.cursor())
    }

    pub const fn span(&self) -> BitSpan<'a> {
        self.span
    }

    #[inline]
    pub const fn bit_pos(&self) -> u64 {
        self.at - self.span.start
    }

    #[inline]
    pub const fn remaining(&self) -> u64 {
        self.span.end - self.at
    }

    #[inline]
    pub const fn at_end(&self) -> bool {
        self.at == self.span.end
    }

    #[inline]
    pub const fn remaining_span(&self) -> BitSpan<'a> {
        BitSpan {
            start: self.at,
            ..self.span
        }
    }

    #[inline(always)]
    pub(crate) fn require(&self, requested: u64) -> Result<(), Fault> {
        if self.remaining() < requested {
            Err(self.eof(requested))
        } else {
            Ok(())
        }
    }

    #[cold]
    pub(crate) fn eof(&self, requested: u64) -> Fault {
        Fault::Eof {
            position: self.bit_pos(),
            length: self.span.bit_len(),
            requested,
        }
    }

    /// Borrow the next bits and advance only on success.
    #[inline]
    pub fn take(&mut self, bits: u64) -> Result<BitSpan<'a>, Fault> {
        self.require(bits)?;
        let start = self.at;
        self.at += bits;
        Ok(BitSpan {
            start,
            end: self.at,
            ..self.span
        })
    }

    #[inline]
    pub fn sub_reader(&mut self, bits: u64) -> Result<Self, Fault> {
        Ok(self.take(bits)?.cursor())
    }

    #[inline]
    pub fn skip_bits(&mut self, bits: u64) -> Result<(), Fault> {
        self.require(bits)?;
        self.at += bits;
        Ok(())
    }

    pub fn skip_remaining(&mut self) {
        self.at = self.span.end;
    }

    /// Advance to the next byte boundary in the underlying packet.
    #[inline]
    pub fn align_byte(&mut self) -> Result<(), Fault> {
        self.skip_bits(self.at.wrapping_neg() & 7)
    }

    #[inline(always)]
    pub fn read_bit(&mut self) -> Result<bool, Fault> {
        self.require(1)?;
        let bit = self.at;
        self.at += 1;
        let byte = self.span.data[(bit >> 3) as usize];
        Ok((u64::from(byte) >> (bit & 7)) & 1 != 0)
    }

    /// Up to 64 bits, little-endian. Width zero leaves the cursor in place.
    #[inline(always)]
    pub fn read_bits(&mut self, count: u32) -> Result<u64, Fault> {
        if count.wrapping_sub(1) >= 64 {
            return if count == 0 {
                Ok(0)
            } else {
                Err(Fault::InvalidReadWidth { count })
            };
        }
        self.require(count.into())?;
        let pos = self.at;
        self.at += u64::from(count);
        Ok(extract(
            self.span.data,
            (pos >> 3) as usize,
            (pos & 7) as u32,
            count,
        ))
    }

    /// The next 57 or more physical bits. Used for variable-length reads that
    /// check the committed size separately against the logical window.
    #[inline(always)]
    pub(crate) fn lookahead(&self) -> u64 {
        word(self.span.data, (self.at >> 3) as usize) >> (self.at & 7)
    }

    #[inline]
    pub fn read_signed_bits(&mut self, count: u32) -> Result<i64, Fault> {
        let raw = self.read_bits(count)?;
        let shift = 64u32.wrapping_sub(count);
        Ok((raw.wrapping_shl(shift) as i64).wrapping_shr(shift))
    }

    #[inline]
    pub fn read_u8(&mut self) -> Result<u8, Fault> {
        self.require(8)?;
        let pos = self.at;
        self.at += 8;
        let byte = (pos >> 3) as usize;
        let bytes = &self.span.data[byte..];
        // A final unaligned byte always spans two physical bytes.
        Ok(match bytes.first_chunk() {
            Some(pair) => (u16::from_le_bytes(*pair) >> (pos & 7)) as u8,
            None => bytes[0],
        })
    }

    #[inline]
    pub fn read_u16(&mut self) -> Result<u16, Fault> {
        Ok(self.read_bits(16)? as u16)
    }

    #[inline]
    pub fn read_u32(&mut self) -> Result<u32, Fault> {
        if self.at & 7 != 0 {
            return Ok(self.read_bits(32)? as u32);
        }
        self.require(32)?;
        let byte = (self.at >> 3) as usize;
        self.at += 32;
        Ok(u32::from_le_bytes(
            self.span.data[byte..byte + 4].try_into().unwrap(),
        ))
    }

    #[inline]
    pub fn read_u64(&mut self) -> Result<u64, Fault> {
        self.read_bits(64)
    }

    #[inline]
    pub fn read_i32(&mut self) -> Result<i32, Fault> {
        Ok(self.read_u32()? as i32)
    }

    #[inline]
    pub fn read_i64(&mut self) -> Result<i64, Fault> {
        Ok(self.read_u64()? as i64)
    }

    #[inline]
    pub fn read_f32(&mut self) -> Result<f32, Fault> {
        self.read_u32().map(f32::from_bits)
    }

    #[inline]
    pub fn read_f64(&mut self) -> Result<f64, Fault> {
        self.read_u64().map(f64::from_bits)
    }

    /// Allocate only after the entire body fits. For a reusable destination
    /// use [Self::read_into]; for zero-copy framing use [Self::take].
    pub fn read_bytes(&mut self, count: usize) -> Result<Vec<u8>, Fault> {
        Ok(self.take(byte_bits(count)?)?.to_vec())
    }

    #[inline]
    pub fn read_into(&mut self, dst: &mut [u8]) -> Result<(), Fault> {
        self.take(byte_bits(dst.len())?)?.pack(dst);
        Ok(())
    }

    #[inline(always)]
    pub fn copy_bits_to(&mut self, dst: &mut [u8], count: u64) -> Result<(), Fault> {
        check_capacity(dst.len(), count)?;
        let bits = self.take(count)?;
        bits.pack(&mut dst[..bits.byte_len()]);
        Ok(())
    }

    #[inline]
    pub fn matches_remaining(&self, bytes: &[u8], bits: u64) -> bool {
        self.remaining() == bits && self.remaining_span().matches(bytes)
    }

    #[inline]
    pub const fn position(&self) -> u64 {
        self.bit_pos()
    }

    #[inline]
    pub const fn len_bits(&self) -> u64 {
        self.span.bit_len()
    }

    #[inline]
    pub const fn bits_remaining(&self) -> u64 {
        self.remaining()
    }
}

#[inline]
fn byte_bits(count: usize) -> Result<u64, Fault> {
    match (count as u64).checked_mul(8) {
        Some(bits) => Ok(bits),
        None => Err(Fault::InvalidByteLength { count }),
    }
}
