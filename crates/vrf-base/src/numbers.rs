#![forbid(unsafe_code)]

//! Unreal variable-width integers, quantized vectors and compressed rotations.

use crate::{Cursor, Fault};

impl Cursor<'_> {
    /// SerializeInt encodes a value below an exclusive maximum. For a
    /// non-power of two only some prefixes have room for a final bit.
    #[inline]
    pub fn read_uint(&mut self, max: u32) -> Result<u32, Fault> {
        let Some(width) = max.checked_ilog2() else {
            return Err(Fault::InvalidSerializedIntMax { max });
        };
        if width == 0 {
            return Ok(0);
        }
        // The low part and optional high bit always fit in one lookahead.
        // Commit the low part first, even on a truncated high bit.
        self.require(width.into())?;
        let raw = self.lookahead() as u32;
        let high = 1u32 << width;
        let low = raw & (high - 1);
        self.at += u64::from(width);
        let more = u32::from(low < max - high);
        self.skip_bits(more.into())?;
        Ok(low | (raw & high & more.wrapping_neg()))
    }

    #[inline]
    pub fn read_serialized_int(&mut self, max: u32) -> Result<u32, Fault> {
        self.read_uint(max)
    }

    /// SerializeIntPacked stores a continuation flag in bit zero of each
    /// byte. All five possible groups fit in a single unaligned load.
    #[inline]
    pub fn packed(&mut self) -> Result<u32, Fault> {
        let raw = self.lookahead();
        let remaining = self.remaining();
        // The sentinel stops the scan at the fifth byte. That byte has
        // only four usable payload bits and is validated separately.
        let last = ((!raw & 0x0101_0101) | (1 << 32)).trailing_zeros();
        let size = u64::from(last + 8);
        if remaining < size {
            self.at += remaining & !7;
            return Err(Fault::Eof {
                position: self.bit_pos(),
                length: self.len_bits(),
                requested: 8,
            });
        }
        self.at += size;
        // Remove continuation bits in pairs, then join the two pairs.
        let lanes = (raw as u32 >> 1) & 0x7f7f_7f7f;
        let pairs = (lanes & 0x007f_007f) | ((lanes >> 1) & 0x3f80_3f80);
        let four = (pairs & 0x3fff) | ((pairs >> 2) & 0x0fff_c000);
        if last < 32 {
            let unused = 32 - (last / 8 + 1) * 7;
            return Ok(four & (u32::MAX >> unused));
        }
        let final_byte = (raw >> 32) as u8;
        if final_byte & 1 != 0 {
            Err(Fault::MalformedIntPacked {
                position: self.bit_pos() - 40,
            })
        } else if final_byte > 30 {
            Err(Fault::IntPackedOverflow {
                position: self.bit_pos() - 40,
            })
        } else {
            Ok(four | (u32::from(final_byte) << 27))
        }
    }

    #[inline]
    pub fn read_int_packed(&mut self) -> Result<u32, Fault> {
        self.packed()
    }

    /// A noncanonical but complete integer is consumed and yields None.
    #[inline]
    pub fn read_minimal_int_packed(&mut self) -> Result<Option<u32>, Fault> {
        let start = self.at;
        let n = self.packed()?;
        let size = self.at - start;
        Ok((size == 8 || n >> (7 * (size / 8 - 1)) != 0).then_some(n))
    }

    /// Read a RepLayout handle (encoded as handle + 1) and its bit length.
    /// A zero terminator has no length. The payload remains unread.
    #[inline]
    pub fn read_packed_field_header(&mut self) -> Result<Option<(u32, u32)>, Fault> {
        let raw = self.lookahead() as u32;
        let handle_bits = 8 + (raw & 1) * 8;
        let second = raw >> handle_bits;
        let total = u64::from(handle_bits + 8 + (second & 1) * 8);
        // Two groups each cover most handles and widths. Fall back for
        // longer groups, a terminator or a partial header.
        if raw & 0x101 == 0x101 || second & 0x101 == 0x101 || self.remaining() < total {
            return self.long_header();
        }
        let handle = two_groups(raw);
        if handle == 0 {
            self.at += u64::from(handle_bits);
            return Ok(None);
        }
        self.at += total;
        Ok(Some((handle - 1, two_groups(second))))
    }

    #[inline(never)]
    fn long_header(&mut self) -> Result<Option<(u32, u32)>, Fault> {
        match self.packed()? {
            0 => Ok(None),
            n => Ok(Some((n - 1, self.packed()?))),
        }
    }

    /// A full precision vector in three little-endian IEEE doubles.
    #[inline]
    pub fn read_vector(&mut self) -> Result<[f64; 3], Fault> {
        Ok([self.read_f64()?, self.read_f64()?, self.read_f64()?])
    }

    #[inline]
    pub fn read_vector_f32(&mut self) -> Result<[f32; 3], Fault> {
        Ok([self.read_f32()?, self.read_f32()?, self.read_f32()?])
    }

    /// A 7-bit header holds the component width and a scaling flag. A zero
    /// width selects full precision components, with that flag selecting f64.
    #[inline(always)]
    pub fn read_packed_vector(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        self.vector::<false>(scale)
    }

    #[inline]
    pub fn read_quantized_vector(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        self.read_packed_vector(scale)
    }

    /// Retain f64 precision while rejecting non-finite f32 projections.
    #[inline(always)]
    pub fn read_quantized_vector_for_f32(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        self.vector::<true>(scale)
    }

    #[inline(always)]
    fn vector<const FINITE: bool>(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        if scale == 0 {
            return Err(Fault::InvalidVectorScale { scale });
        }
        if let Some((values, scaled)) = self.short_vector() {
            return Ok(if scaled {
                values.map(|v| v as f64 / f64::from(scale))
            } else {
                values.map(|v| v as f64)
            });
        }
        self.wide_vector::<FINITE>(scale)
    }

    #[inline(never)]
    fn wide_vector<const FINITE: bool>(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        let position = self.bit_pos();
        let header = self.read_bits(7)? as u32;
        let width = header & 63;
        let scaled = header >= 64;
        let values = match width {
            0 => {
                let xyz = if scaled {
                    self.read_vector()?
                } else {
                    self.read_vector_f32()?.map(f64::from)
                };
                if FINITE && xyz.iter().any(|&v| !(v as f32).is_finite()) {
                    return Err(Fault::InvalidVectorComponent { position });
                }
                return Ok(xyz);
            }
            // Small triples are atomic on truncation. Larger triples
            // commit complete components one at a time.
            1..=21 => triple(self.read_bits(3 * width)?, width),
            _ => [
                self.read_signed_bits(width)?,
                self.read_signed_bits(width)?,
                self.read_signed_bits(width)?,
            ],
        };
        if scaled {
            Ok(values.map(|v| v as f64 / f64::from(scale)))
        } else {
            Ok(values.map(|v| v as f64))
        }
    }

    #[inline]
    fn short_vector(&mut self) -> Option<([i64; 3], bool)> {
        // Even an unaligned 21-bit triple and header fit in ten bytes.
        let start = (self.at >> 3) as usize;
        let bytes = self.span.data.get(start..start + 10)?;
        let lo = u64::from_le_bytes(*bytes.first_chunk()?);
        let off = (self.at & 7) as u32;
        let header = (lo >> off) as u32;
        let width = header & 63;
        let total = u64::from(width * 3 + 7);
        if width.wrapping_sub(1) >= 21 || total > self.remaining() {
            return None;
        }
        let hi = u16::from_le_bytes(*bytes.last_chunk()?);
        let packed = (lo >> (off + 7)) | (u64::from(hi) << (57 - off));
        self.at += total;
        Some((triple(packed, width), header & 64 != 0))
    }

    /// Read pitch, yaw and roll in degrees. Each component has a separate
    /// presence bit. An absent angle is exactly zero.
    #[inline]
    pub fn read_rotator(&mut self, width: u32) -> Result<[f32; 3], Fault> {
        let Some(steps) = 1u32.checked_shl(width) else {
            return Err(Fault::InvalidRotatorWidth { width });
        };
        let degrees = 360.0 / steps as f32;
        let mut result = [0.0; 3];
        for value in &mut result {
            if self.read_bit()? {
                *value = self.read_bits(width)? as f32 * degrees;
            }
        }
        Ok(result)
    }

    #[inline]
    pub fn read_compressed_rotator(&mut self, width: u32) -> Result<[f32; 3], Fault> {
        self.read_rotator(width)
    }
}

#[inline]
fn triple(raw: u64, width: u32) -> [i64; 3] {
    let bound = 1i64 << width;
    let sign = bound / 2;
    let mask = bound - 1;
    [raw, raw >> width, raw >> (2 * width)].map(|v| ((v as i64 & mask) ^ sign) - sign)
}

#[inline]
fn two_groups(raw: u32) -> u32 {
    let high = (raw >> 2) & 0x3f80;
    ((raw >> 1) & 0x7f) | (high & (raw & 1).wrapping_neg())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_two_byte_prefixes_ignore_unrelated_lookahead() {
        for raw in 0..=u16::MAX {
            let [a, b] = raw.to_le_bytes();
            let mut expected = u32::from(a / 2);
            if a & 1 != 0 {
                expected += 128 * u32::from(b / 2);
            }
            assert_eq!(two_groups(u32::from(raw) | 0xffff_0000), expected);
        }
    }

    #[test]
    fn sign_extension_is_independent_in_each_short_vector_lane() {
        for width in 1..=21 {
            let half = 1i64 << (width - 1);
            let limits = [-half, -1, 0, half - 1];
            for x in limits {
                for y in limits {
                    for z in limits {
                        let expected = [x, y, z];
                        let word = expected.into_iter().rev().fold(u64::MAX, |word, v| {
                            (word << width) | (v as u64 & ((1 << width) - 1))
                        });
                        assert_eq!(triple(word, width), expected);
                    }
                }
            }
        }
    }
}
