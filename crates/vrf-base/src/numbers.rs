#![forbid(unsafe_code)]

//! Unreal variable-width integers, quantized vectors and compressed rotations.

use crate::{Cursor, Fault};

impl Cursor<'_> {
    /// SerializeInt encodes a value below an exclusive maximum. For a
    /// non-power of two only some prefixes have room for a final bit.
    #[inline]
    pub fn read_uint(&mut self, max: u32) -> Result<u32, Fault> {
        let width = max
            .checked_ilog2()
            .ok_or(Fault::InvalidSerializedIntMax { max })?;
        let low = self.read_bits(width)? as u32;
        let high = 1 << width;
        if low < max - high && self.read_bit()? {
            Ok(low | high)
        } else {
            Ok(low)
        }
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
        if raw & 1 == 0 && remaining >= 8 {
            self.at += 8;
            return Ok((raw as u8 >> 1).into());
        }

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
        let first = (raw >> 1) as u32 & 0x7f;
        let pair = first | ((raw >> 2) as u32 & 0x3f80);
        let triple = pair | ((raw >> 3) as u32 & 0x1f_c000);
        let four = triple | ((raw >> 4) as u32 & 0x0fe0_0000);
        match last {
            8 => Ok(pair),
            16 => Ok(triple),
            24 => Ok(four),
            _ => {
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
        let bits = self.lookahead();
        let left = self.remaining();
        let first = bits as u8;
        if first & 1 == 0 && left >= 8 {
            if first == 0 {
                self.at += 8;
                return Ok(None);
            }
            let handle = u32::from(first / 2) - 1;
            let width = (bits as u32 >> 9) & 127;
            match bits as u32 & 0x10100 {
                0 | 0x10000 if left >= 16 => {
                    self.at += 16;
                    return Ok(Some((handle, width)));
                }
                0x100 if left >= 24 => {
                    self.at += 24;
                    let extra = (bits as u32 >> 10) & 0x3f80;
                    return Ok(Some((handle, width | extra)));
                }
                _ => {}
            }
        }
        self.long_header()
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
    #[inline]
    pub fn read_packed_vector(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        self.vector::<false>(scale)
    }

    #[inline]
    pub fn read_quantized_vector(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        self.read_packed_vector(scale)
    }

    /// Retain f64 precision while rejecting non-finite f32 projections.
    #[inline]
    pub fn read_quantized_vector_for_f32(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        self.vector::<true>(scale)
    }

    #[inline(always)]
    fn vector<const FINITE: bool>(&mut self, scale: u32) -> Result<[f64; 3], Fault> {
        if scale == 0 {
            return Err(Fault::InvalidVectorScale { scale });
        }
        let (values, scaled) = if let Some(pair) = self.short_vector() {
            pair
        } else {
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
            (values, scaled)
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
        let hi = u64::from_le_bytes(*bytes.last_chunk()?);
        let packed = (lo >> (off + 7)) | (hi << (9 - off));
        self.at += total;
        Some((triple(packed, width), header & 64 != 0))
    }

    /// Read pitch, yaw and roll in degrees. Each component has a separate
    /// presence bit. An absent angle is exactly zero.
    #[inline]
    pub fn read_rotator(&mut self, width: u32) -> Result<[f32; 3], Fault> {
        let steps = 1u32
            .checked_shl(width)
            .ok_or(Fault::InvalidRotatorWidth { width })?;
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
    let shift = 64 - width;
    [raw, raw >> width, raw >> (2 * width)].map(|v| ((v << shift) as i64) >> shift)
}
