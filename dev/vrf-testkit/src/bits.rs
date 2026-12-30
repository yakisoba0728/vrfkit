//! Unaligned bit strings remain directly editable by malformed-input tests.
#![forbid(unsafe_code)]

use crate::{add_fstring, add_fstring_utf16, count, packed_bytes};

#[cfg(test)]
mod tests;

/// One element per bit, least significant bit first. Import [BitWrite] for the encoders.
pub type BitBuf = Vec<bool>;
/// The original testkit spelling for [BitBuf].
pub type BitWriter = BitBuf;

/// All methods append at the current position, including strings and whole bytes.
pub trait BitWrite {
    fn as_bits(&self) -> &[bool];
    fn bit(&mut self, value: bool) -> &mut Self;

    fn extend_bits(&mut self, bits: &[bool]) -> &mut Self {
        for &value in bits {
            self.bit(value);
        }
        self
    }

    fn repeat(&mut self, value: bool, count: usize) -> &mut Self {
        for _ in 0..count {
            self.bit(value);
        }
        self
    }

    /// Append the low bits of an integer, discarding any higher bits.
    fn bits(&mut self, value: u64, width: u32) -> &mut Self {
        assert!(width <= 64);
        for index in 0..width {
            self.bit((value >> index) & 1 == 1);
        }
        self
    }

    /// Fixed-width unsigned field. Reject values which would be truncated.
    fn uint(&mut self, value: u64, width: u32) -> &mut Self {
        assert!(64 - value.leading_zeros() <= width);
        self.bits(value, width)
    }

    fn u8(&mut self, value: u8) -> &mut Self {
        self.bits(value.into(), 8)
    }

    fn u16(&mut self, value: u16) -> &mut Self {
        self.bits(value.into(), 16)
    }

    fn u32(&mut self, value: u32) -> &mut Self {
        self.bits(value.into(), 32)
    }

    fn i32(&mut self, value: i32) -> &mut Self {
        self.u32(value as u32)
    }

    fn u64(&mut self, value: u64) -> &mut Self {
        self.bits(value, 64)
    }

    fn f32(&mut self, value: f32) -> &mut Self {
        self.u32(value.to_bits())
    }

    fn f64(&mut self, value: f64) -> &mut Self {
        self.u64(value.to_bits())
    }

    fn bytes(&mut self, raw: &[u8]) -> &mut Self {
        for byte in raw {
            self.u8(*byte);
        }
        self
    }

    fn fstring(&mut self, text: &str) -> &mut Self {
        let mut bytes = Vec::new();
        add_fstring(&mut bytes, text);
        self.bytes(&bytes)
    }

    fn fstring_utf16(&mut self, text: &str) -> &mut Self {
        let mut bytes = Vec::new();
        add_fstring_utf16(&mut bytes, text);
        self.bytes(&bytes)
    }

    /// Unreal SerializeIntPacked uses the low bit for continuation.
    fn int_packed(&mut self, value: u32) -> &mut Self {
        for byte in packed_bytes(value) {
            self.u8(byte);
        }
        self
    }

    /// Unreal SerializeInt with an exclusive upper bound. After the fixed
    /// prefix, only prefixes with two legal completions get another bit.
    fn serialized_int(&mut self, value: u32, max: u32) -> &mut Self {
        assert!(value < max, "SerializeInt value {value} outside 0..{max}");
        let width = max.ilog2();
        let threshold = 1 << width;
        let needs_high = value & (threshold - 1) < max - threshold;
        self.bits(value.into(), width + u32::from(needs_high))
    }

    /// Signed integer components as they appear on the wire. The caller
    /// supplies the quantized integers. Set scaled to request division by
    /// the field's scale when the vector is read.
    fn quantized_vector(&mut self, xyz: [i64; 3], scaled: bool) -> &mut Self {
        let width = xyz.map(signed_width).into_iter().max().unwrap();
        self.vector_with_width(xyz, width, scaled)
    }

    /// Explicit width supports non-minimal encodings and boundary cases.
    fn vector_with_width(&mut self, xyz: [i64; 3], width: u32, scaled: bool) -> &mut Self {
        assert!((1..=63).contains(&width));
        assert!(xyz.into_iter().all(|n| signed_width(n) <= width));
        self.bits(u64::from(width) | (u64::from(scaled) << 6), 7);
        for n in xyz {
            self.bits(n as u64, width);
        }
        self
    }

    /// Zero-width, unscaled quantized-vector fallback.
    fn vector_f32(&mut self, xyz: [f32; 3]) -> &mut Self {
        self.bits(0, 7);
        for n in xyz {
            self.f32(n);
        }
        self
    }

    /// Zero-width, scaled quantized-vector fallback.
    fn vector_f64(&mut self, xyz: [f64; 3]) -> &mut Self {
        self.bits(64, 7);
        for n in xyz {
            self.f64(n);
        }
        self
    }

    /// Pitch, yaw and roll as unsigned fractions of one turn. An absent
    /// component costs one bit. A present zero is distinct on the wire.
    fn rotator(&mut self, axes: [Option<u32>; 3], width: u32) -> &mut Self {
        assert!(width < 32);
        for axis in axes {
            self.bit(axis.is_some());
            if let Some(value) = axis {
                self.uint(value.into(), width);
            }
        }
        self
    }

    /// Append a size in bits and the exact payload, without intermediate padding.
    fn sized(&mut self, value: &[bool]) -> &mut Self {
        self.int_packed(count(value.len())).extend_bits(value)
    }

    /// A replicated property or RPC parameter, given its zero-based handle.
    fn field(&mut self, handle: u32, value: &[bool]) -> &mut Self {
        self.int_packed(handle.checked_add(1).expect("field handle overflow"))
            .sized(value)
    }

    fn bit_len(&self) -> u32 {
        count(self.as_bits().len())
    }

    /// Pack with zero padding and return the logical bit length.
    fn finish(&self) -> (Vec<u8>, u32) {
        (pack(self.as_bits()), self.bit_len())
    }

    /// Pack with a final set bit for the packet reader. Leaves the buffer unchanged.
    fn terminated(&self) -> Vec<u8> {
        let bits = self.as_bits();
        let mut out = pack(bits);
        if bits.len() % 8 == 0 {
            out.push(1);
        } else {
            out[bits.len() / 8] |= 1 << (bits.len() % 8);
        }
        out
    }
}

fn signed_width(value: i64) -> u32 {
    let magnitude = if value < 0 { !value } else { value };
    65 - magnitude.leading_zeros()
}

// Appending whole bytes is common in large synthetic replays, even at an
// unaligned logical bit offset. Keep a direct expansion of each possible byte.
const BYTE_BITS: [[bool; 8]; 256] = {
    let mut table = [[false; 8]; 256];
    let mut value = 0;
    while value < table.len() {
        let mut bit = 0;
        while bit < 8 {
            table[value][bit] = value & (1 << bit) != 0;
            bit += 1;
        }
        value += 1;
    }
    table
};

impl BitWrite for BitBuf {
    fn as_bits(&self) -> &[bool] {
        self
    }

    fn bit(&mut self, value: bool) -> &mut Self {
        self.push(value);
        self
    }

    fn bits(&mut self, mut value: u64, mut width: u32) -> &mut Self {
        assert!(width <= 64);
        while width >= 8 {
            self.u8(value as u8);
            value >>= 8;
            width -= 8;
        }
        if width != 0 {
            self.extend_from_slice(&BYTE_BITS[value as u8 as usize][..width as usize]);
        }
        self
    }

    fn u8(&mut self, value: u8) -> &mut Self {
        self.extend_from_slice(&BYTE_BITS[value as usize]);
        self
    }

    fn extend_bits(&mut self, bits: &[bool]) -> &mut Self {
        self.extend_from_slice(bits);
        self
    }

    fn repeat(&mut self, value: bool, count: usize) -> &mut Self {
        self.extend(std::iter::repeat_n(value, count));
        self
    }
}

/// Pack LSB first and leave unused high bits clear.
pub fn pack(mut bits: &[bool]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(bits.len().div_ceil(8));
    while let Some((&[a, b, c, d, e, f, g, h], rest)) = bits.split_first_chunk() {
        bytes.push(
            u8::from(a)
                | u8::from(b) << 1
                | u8::from(c) << 2
                | u8::from(d) << 3
                | u8::from(e) << 4
                | u8::from(f) << 5
                | u8::from(g) << 6
                | u8::from(h) << 7,
        );
        bits = rest;
    }
    if !bits.is_empty() {
        bytes.push(
            bits.iter()
                .rev()
                .fold(0, |acc, &bit| acc * 2 + u8::from(bit)),
        );
    }
    bytes
}

/// Expand all bits of every byte, including padding.
pub fn unpack(bytes: &[u8]) -> BitBuf {
    let mut out = BitBuf::with_capacity(bytes.len() * 8);
    out.bytes(bytes);
    out
}
