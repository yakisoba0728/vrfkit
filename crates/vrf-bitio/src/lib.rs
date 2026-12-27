//! LSB-first bit reader for Unreal Engine replay streams.
//!
//! Values can straddle bytes. Bit `i` is `data[i >> 3] >> (i & 7) & 1`.
//! Packed integers, quantized vectors and strings have variable widths.
//! Truncation anywhere inside a reader's window returns a [`BitError`].
//!
//! # Features
//!
//! The crate is `no_std` whenever it is not being tested. `alloc` (default)
//! adds the two allocating string readers, `read_fstring` and
//! `read_terminated_fstring`. Both validators work without `alloc`.

#![forbid(unsafe_code)]
#![cfg_attr(not(test), no_std)]

#[cfg(feature = "alloc")]
extern crate alloc;

#[cfg(feature = "alloc")]
use alloc::string::String;
use core::fmt;

/// Shared limit on an archive FString body, in bytes including any final
/// null. Container metadata, schema paths, streaming levels and channel names
/// use this limit. The readers take an explicit limit because individual
/// fields such as the friendly name have tighter bounds.
pub const MAX_ARCHIVE_FSTRING_BYTES: i64 = 1024 * 1024;

/// Five 7-bit chunks cover a `u32` (35 bits); a sixth means a malformed stream.
const MAX_INT_PACKED_BYTES: u32 = 5;

const LAST_INT_PACKED_SHIFT: u32 = 7 * (MAX_INT_PACKED_BYTES - 1);

/// The final chunk's largest legal payload: at shift 28 a `u32` has 4 bits left.
const LAST_INT_PACKED_MAX: u32 = u32::MAX >> LAST_INT_PACKED_SHIFT;

/// Positions are bit offsets within the reader's window.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BitError {
    /// Fewer bits remain than requested in this window.
    Eof {
        position: u64,
        length: u64,
        requested: u64,
    },
    /// An `IntPacked` value did not terminate within five bytes.
    MalformedIntPacked {
        /// Where the value started.
        position: u64,
    },
    /// An `IntPacked` value's fifth chunk does not fit the 4 bits a `u32` has
    /// left at shift 28.
    IntPackedOverflow {
        /// Where the value started.
        position: u64,
    },
    /// `read_serialized_int` was given a zero maximum.
    InvalidSerializedIntMax {
        /// The rejected maximum.
        max: u32,
    },
    /// `read_bits` was asked for more bits than a `u64` can hold.
    InvalidReadWidth {
        /// The rejected bit count.
        count: u32,
    },
    /// A compressed rotator's bit width cannot be used with its `u32` scale.
    InvalidRotatorWidth {
        /// The rejected width; supported widths are `0..=31`.
        width: u32,
    },
    /// `read_quantized_vector` was given a zero divisor.
    InvalidVectorScale {
        /// The rejected scale.
        scale: u32,
    },
    /// A vector component would be non-finite in a checked f32 projection.
    InvalidVectorComponent {
        /// Where the vector header started.
        position: u64,
    },
    /// A length prefix beyond the caller's cap or the remaining stream.
    InvalidLength {
        /// Where the length prefix started.
        position: u64,
        length: i64,
    },
    /// A requested bit length exceeds what a supplied byte slice holds.
    InvalidBitLength {
        /// In bits, as is `available`.
        requested: u64,
        available: u64,
    },
    /// A string's bytes were not valid UTF-8 / UTF-16.
    InvalidString {
        /// Where the string started.
        position: u64,
    },
}

impl fmt::Display for BitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Eof {
                position,
                length,
                requested,
            } => write!(
                f,
                "unexpected end of archive: needed {requested} bit(s) at position {position} of {length}"
            ),
            Self::MalformedIntPacked { position } => write!(
                f,
                "packed integer at position {position} did not terminate within {MAX_INT_PACKED_BYTES} bytes"
            ),
            Self::IntPackedOverflow { position } => write!(
                f,
                "packed integer at position {position} does not fit in a u32"
            ),
            Self::InvalidSerializedIntMax { max } => {
                write!(f, "serialized int maximum must be positive, got {max}")
            }
            Self::InvalidReadWidth { count } => {
                write!(f, "bit read width must be 0..=64, got {count}")
            }
            Self::InvalidRotatorWidth { width } => {
                write!(f, "compressed rotator width must be 0..=31, got {width}")
            }
            Self::InvalidVectorScale { scale } => {
                write!(f, "quantized vector scale must be positive, got {scale}")
            }
            Self::InvalidVectorComponent { position } => {
                write!(
                    f,
                    "vector at position {position} has a non-finite f32 component"
                )
            }
            Self::InvalidLength { position, length } => {
                write!(f, "invalid length {length} at position {position}")
            }
            Self::InvalidBitLength {
                requested,
                available,
            } => write!(
                f,
                "requested bit length {requested} exceeds {available} available bits"
            ),
            Self::InvalidString { position } => {
                write!(f, "malformed string at position {position}")
            }
        }
    }
}

impl core::error::Error for BitError {}

/// Result alias for bit reads.
pub type Result<T> = core::result::Result<T, BitError>;

/// A cursor over a borrowed bit stream. Sub-readers share the buffer, so
/// framing a bunch into blocks and a block into fields allocates nothing.
/// Each window reports positions from its start, which may be mid-byte.
#[derive(Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    // Absolute offsets let each read index the backing slice directly.
    // The invariant is start_bit <= cursor <= end <= data.len() * 8.
    start_bit: u64,
    cursor: u64,
    end: u64,
}

// Preserve the window-relative fields used in debug output.
impl fmt::Debug for BitReader<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BitReader")
            .field("data", &self.data)
            .field("start_bit", &self.start_bit)
            .field("pos", &self.position())
            .field("len", &self.len_bits())
            .finish()
    }
}

#[cfg(feature = "alloc")]
fn decode_fstring_bytes(bytes: &[u8], utf16: bool, bad: BitError) -> Result<String> {
    if utf16 {
        let bytes = if bytes.ends_with(&[0, 0]) {
            &bytes[..bytes.len() - 2]
        } else {
            bytes
        };
        let units = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]));
        // Checkpoint paths are usually ASCII. Decode into one allocation in
        // that case; multi-byte scalars can still grow the string as needed.
        let mut text = String::with_capacity(bytes.len() / 2);
        for scalar in char::decode_utf16(units) {
            let Ok(ch) = scalar else {
                return Err(bad);
            };
            text.push(ch);
        }
        Ok(text)
    } else {
        let bytes = if bytes.last() == Some(&0) {
            &bytes[..bytes.len() - 1]
        } else {
            bytes
        };
        core::str::from_utf8(bytes)
            .map(String::from)
            .map_err(|_| bad)
    }
}

impl<'a> BitReader<'a> {
    /// Create a reader over every bit of `data`.
    #[must_use]
    pub fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            start_bit: 0,
            cursor: 0,
            end: (data.len() as u64) * 8,
        }
    }

    /// Create a reader over the first `bit_len` bits of `data`, for a payload
    /// whose wire-declared length leaves padding in its final byte.
    ///
    /// [`BitError::InvalidBitLength`] when `bit_len` exceeds `data`.
    pub fn with_bit_len(data: &'a [u8], bit_len: u64) -> Result<Self> {
        let available = (data.len() as u64).saturating_mul(8);
        if bit_len > available {
            return Err(BitError::InvalidBitLength {
                requested: bit_len,
                available,
            });
        }
        Ok(Self {
            data,
            start_bit: 0,
            cursor: 0,
            end: bit_len,
        })
    }

    /// Bits consumed so far.
    #[must_use]
    #[inline]
    pub const fn position(&self) -> u64 {
        self.cursor - self.start_bit
    }

    /// Total window length in bits.
    #[must_use]
    #[inline]
    pub const fn len_bits(&self) -> u64 {
        self.end - self.start_bit
    }

    /// Bits left to read.
    #[must_use]
    #[inline]
    pub const fn bits_remaining(&self) -> u64 {
        self.end - self.cursor
    }

    /// Whether the window is fully consumed.
    #[must_use]
    #[inline]
    pub const fn at_end(&self) -> bool {
        self.cursor >= self.end
    }

    #[inline]
    fn need(&self, bits: u64) -> Result<()> {
        if self.bits_remaining() < bits {
            // Inline on purpose: a #[cold] builder taking &self cost ~2%; see
            // docs/PERFORMANCE_NOTES.md#cold-path-builders-stay-free-functions.
            return Err(BitError::Eof {
                position: self.position(),
                length: self.len_bits(),
                requested: bits,
            });
        }
        Ok(())
    }

    /// Callers mask off any padding in the last word.
    #[inline]
    fn load_u64(&self, byte: usize) -> u64 {
        match self.data.get(byte..).and_then(<[u8]>::first_chunk::<8>) {
            Some(chunk) => u64::from_le_bytes(*chunk),
            None => load_u64_padded(self.data, byte),
        }
    }

    /// Read a single bit.
    #[inline]
    pub fn read_bit(&mut self) -> Result<bool> {
        self.need(1)?;
        let abs = self.cursor;
        // The bounds check above makes this fallback unreachable.
        let byte = self.data.get((abs >> 3) as usize).copied().unwrap_or(0);
        let bit = (byte >> (abs & 7)) & 1;
        self.cursor += 1;
        Ok(bit != 0)
    }

    /// Read `count` bits (0..=64) LSB-first into the low bits of a `u64`.
    /// A larger count returns [`BitError::InvalidReadWidth`] without consuming
    /// input, including when the stream would also be too short.
    #[inline]
    pub fn read_bits(&mut self, count: u32) -> Result<u64> {
        if count > 64 {
            return Err(BitError::InvalidReadWidth { count });
        }
        if count == 0 {
            return Ok(0);
        }
        self.need(u64::from(count))?;
        let abs = self.cursor;
        let byte = (abs >> 3) as usize;
        let off = (abs & 7) as u32;

        let value = self.bits_at(byte, off, count);
        self.cursor += u64::from(count);
        Ok(value)
    }

    /// Read and sign-extend a two's-complement integer of up to 64 bits.
    /// A zero-bit value is zero and consumes no input.
    #[inline]
    pub fn read_signed_bits(&mut self, count: u32) -> Result<i64> {
        let value = self.read_bits(count)?;
        if count == 0 {
            return Ok(0);
        }
        Ok(sign_extend(value, count))
    }

    /// Read an already bounded window of 1 through 64 bits.
    #[inline]
    fn bits_at(&self, byte: usize, off: u32, count: u32) -> u64 {
        // An unaligned read can need at most seven bits from a ninth byte.
        let low = self.load_u64(byte) >> off;
        let got = 64 - off;
        if count <= got {
            low & mask_u64(count)
        } else {
            let high = u64::from(self.data.get(byte + 8).copied().unwrap_or(0));
            (low | (high << got)) & mask_u64(count)
        }
    }

    /// Read 8 bits as a byte.
    #[inline]
    pub fn read_u8(&mut self) -> Result<u8> {
        Ok(self.read_bits(8)? as u8)
    }

    /// Read 16 bits little-endian.
    #[inline]
    pub fn read_u16(&mut self) -> Result<u16> {
        Ok(self.read_bits(16)? as u16)
    }

    /// Read 32 bits little-endian.
    #[inline]
    pub fn read_u32(&mut self) -> Result<u32> {
        Ok(self.read_bits(32)? as u32)
    }

    /// Read 32 bits little-endian as a signed integer.
    #[inline]
    pub fn read_i32(&mut self) -> Result<i32> {
        Ok(self.read_u32()? as i32)
    }

    /// Read 64 bits little-endian.
    #[inline]
    pub fn read_u64(&mut self) -> Result<u64> {
        self.read_bits(64)
    }

    /// Read an IEEE-754 single.
    #[inline]
    pub fn read_f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    /// Read an IEEE-754 double.
    #[inline]
    pub fn read_f64(&mut self) -> Result<f64> {
        Ok(f64::from_bits(self.read_u64()?))
    }

    /// Read a RepLayout field header: handle plus one, then its payload bit
    /// count. A zero encoded handle ends the list with no length. This only
    /// consumes the header; the caller still checks the declared payload.
    /// Same errors and final position as the individual packed reads.
    #[inline]
    pub fn read_packed_field_header(&mut self) -> Result<Option<(u32, u32)>> {
        // One load covers a one-byte handle and a one- or two-byte width.
        // The word can include bits beyond the window. Check each possible
        // length before consuming it, even for an eight-bit terminator.
        let remaining = self.bits_remaining();
        if remaining >= 8 {
            let abs = self.cursor;
            let word = self.load_u64((abs >> 3) as usize) >> (abs & 7);
            let first = word as u8;
            if first & 1 == 0 {
                if first == 0 {
                    self.cursor += 8;
                    return Ok(None);
                }
                let handle = u32::from(first >> 1) - 1;
                let width = (word >> 9) as u32 & 127;
                if word & 0x100 == 0 && remaining >= 16 {
                    self.cursor += 16;
                    return Ok(Some((handle, width)));
                }
                if word & 0x1_0000 == 0 && remaining >= 24 {
                    self.cursor += 24;
                    let high = (word >> 17) as u32 & 127;
                    return Ok(Some((handle, width | (high << 7))));
                }
            }
        }
        self.read_field_header_slow()
    }

    // Keep the common path small enough to inline. Long and truncated
    // headers both need the full packed reads from the original position.
    #[inline(never)]
    fn read_field_header_slow(&mut self) -> Result<Option<(u32, u32)>> {
        let Some(handle) = self.read_int_packed()?.checked_sub(1) else {
            return Ok(None);
        };
        Ok(Some((handle, self.read_int_packed()?)))
    }

    /// Read Unreal's `SerializeIntPacked`. Each byte carries seven payload
    /// bits above a continuation bit, least significant chunk first.
    /// On truncation, consume only complete bytes and report the next
    /// eight-bit read as EOF. A fifth continuation takes precedence over
    /// an overflowing fifth payload.
    #[inline]
    pub fn read_int_packed(&mut self) -> Result<u32> {
        let start = self.position();
        let abs = self.cursor;
        let word = self.load_u64((abs >> 3) as usize) >> (abs & 7);
        // The first clear continuation bit ends the integer. With all four
        // set, u32::trailing_zeros returns 32 and we need a fifth byte.
        let stops = !(word as u32) & 0x0101_0101;
        let bytes = stops.trailing_zeros() / 8 + 1;
        let bits = u64::from(bytes) * 8;
        let remaining = self.bits_remaining();
        if bits > remaining {
            // No bit outside the logical window can end a complete byte.
            self.cursor += remaining & !7;
            return Err(BitError::Eof {
                position: self.position(),
                length: self.len_bits(),
                requested: 8,
            });
        }
        self.cursor += bits;
        let low = ((word >> 1) & 0x7F)
            | ((word >> 2) & (0x7F << 7))
            | ((word >> 3) & (0x7F << 14))
            | ((word >> 4) & (0x7F << 21));
        if bytes < MAX_INT_PACKED_BYTES {
            return Ok((low & ((1u64 << (7 * bytes)) - 1)) as u32);
        }

        let last = (word >> 32) as u8;
        if last & 1 != 0 {
            return Err(BitError::MalformedIntPacked { position: start });
        }
        let chunk = u32::from(last >> 1);
        if chunk > LAST_INT_PACKED_MAX {
            return Err(BitError::IntPackedOverflow { position: start });
        }
        Ok(low as u32 | (chunk << LAST_INT_PACKED_SHIFT))
    }

    /// Like [`Self::read_int_packed`], requiring the shortest encoding.
    ///
    /// Returns `Ok(None)` after consuming a complete integer with a redundant
    /// high group. Truncation and overflow have the same errors and cursor
    /// positions as the ordinary reader. A one-byte zero is `Ok(Some(0))`.
    #[inline]
    pub fn read_minimal_int_packed(&mut self) -> Result<Option<u32>> {
        // Most handles, widths and terminators use one group. On continuation
        // let the ordinary reader handle the full value at the original offset.
        let mut probe = self.clone();
        let first = probe.read_u8()?;
        if first & 1 == 0 {
            *self = probe;
            return Ok(Some(u32::from(first >> 1)));
        }
        let start = self.position();
        let value = self.read_int_packed()?;
        // The top group must be nonzero. A successful read consumes at most
        // five groups, so the shift is at most 28.
        let groups = (self.position() - start) / 8;
        Ok((value >= 1 << (7 * (groups - 1))).then_some(value))
    }

    /// Read Unreal's `FBitReader::SerializeInt` in `0..max`. After
    /// `floor(log2(max))` low bits, read a high bit only if setting it
    /// would leave the result strictly below `max`.
    #[inline]
    pub fn read_serialized_int(&mut self, max: u32) -> Result<u32> {
        if max == 0 {
            return Err(BitError::InvalidSerializedIntMax { max });
        }
        let value_bits = max.ilog2();
        let mut value = if value_bits > 0 {
            self.read_bits(value_bits)? as u32
        } else {
            0
        };
        let bit_mask = 1u32 << value_bits;
        if value + bit_mask >= max {
            return Ok(value);
        }
        if self.read_bit()? {
            value |= bit_mask;
        }
        Ok(value)
    }

    /// Read a quantized vector. The low six header bits give the width
    /// of each signed component. Bit 6 selects division by `scale`. With
    /// width zero it selects three doubles (set) or three floats (clear).
    /// A zero `scale` returns [`BitError::InvalidVectorScale`] before reading.
    #[inline(always)]
    pub fn read_quantized_vector(&mut self, scale: u32) -> Result<[f64; 3]> {
        self.quantized_vector::<false>(scale)
    }

    /// Like [`Self::read_quantized_vector`], retaining f64 precision but
    /// requiring each component to remain finite when narrowed to f32.
    /// A range error consumes the complete uncompressed vector.
    #[inline(always)]
    pub fn read_quantized_vector_for_f32(&mut self, scale: u32) -> Result<[f64; 3]> {
        self.quantized_vector::<true>(scale)
    }

    #[inline(always)]
    fn quantized_vector<const CHECK_F32: bool>(&mut self, scale: u32) -> Result<[f64; 3]> {
        if scale == 0 {
            return Err(BitError::InvalidVectorScale { scale });
        }
        let (components, scaled) = if let Some(vector) = self.try_small_vector() {
            vector
        } else {
            let position = self.position();
            let info = self.read_serialized_int(128)?;
            let bits = info & 63;
            let scaled = info & 64 != 0;
            if bits == 0 {
                // Only the uncompressed fallback can exceed f32 range.
                let vector = if scaled {
                    [self.read_f64()?, self.read_f64()?, self.read_f64()?]
                } else {
                    let mut component = || self.read_f32().map(f64::from);
                    [component()?, component()?, component()?]
                };
                if CHECK_F32 && vector.iter().any(|&v| !(v as f32).is_finite()) {
                    return Err(BitError::InvalidVectorComponent { position });
                }
                return Ok(vector);
            }
            (self.read_quantized_components(bits)?, scaled)
        };
        if scaled {
            Ok(components.map(|x| x as f64 / f64::from(scale)))
        } else {
            Ok(components.map(|x| x as f64))
        }
    }

    /// Most movement positions and velocities fit in the low 63 bits of
    /// one word after the 7-bit header. Ten input bytes cover any alignment.
    /// A short logical window must still take the ordinary reads for their
    /// exact EOF positions, even with more bytes in the backing slice.
    #[inline]
    fn try_small_vector(&mut self) -> Option<([i64; 3], bool)> {
        let abs = self.cursor;
        let (low, rest) = self
            .data
            .get((abs >> 3) as usize..)?
            .split_first_chunk::<8>()?;
        let high = rest.first_chunk::<2>()?;
        let offset = (abs & 7) as u32;
        let low = u64::from_le_bytes(*low);
        let header = (low >> offset) as u32;
        let bits = header & 63;
        let width = 7 + 3 * bits;
        if !(1..=21).contains(&bits) || u64::from(width) > self.bits_remaining() {
            return None;
        }
        let shift = offset + 7;
        let packed = (low >> shift) | (u64::from(u16::from_le_bytes(*high)) << (64 - shift));
        self.cursor += u64::from(width);
        Some((Self::unpack_components(packed, bits), header & 64 != 0))
    }

    #[inline]
    fn unpack_components(raw: u64, bits: u32) -> [i64; 3] {
        let mask = (1u64 << bits) - 1;
        let component = |word: u64| sign_extend(word & mask, bits);
        [
            component(raw),
            component(raw >> bits),
            component(raw >> (bits * 2)),
        ]
    }

    /// Packed triples up to 63 bits fail atomically on truncation.
    #[inline]
    fn read_quantized_components(&mut self, bits: u32) -> Result<[i64; 3]> {
        assert!(
            (1..=63).contains(&bits),
            "component_bits must be 1..=63, got {bits}"
        );
        if bits * 3 <= 64 {
            Ok(Self::unpack_components(self.read_bits(bits * 3)?, bits))
        } else {
            Ok([
                self.read_signed_bits(bits)?,
                self.read_signed_bits(bits)?,
                self.read_signed_bits(bits)?,
            ])
        }
    }

    /// Read Unreal's compressed rotator: pitch, yaw and roll, each a presence
    /// bit and then, if set, a `width`-bit value (16 short, 8 byte) scaled to
    /// degrees. `360 / 2^width` divides by a power of two, so it is exact in `f32`.
    /// Widths `0..=31` are supported; a larger width returns
    /// [`BitError::InvalidRotatorWidth`] without consuming presence bits.
    #[inline]
    pub fn read_compressed_rotator(&mut self, width: u32) -> Result<[f32; 3]> {
        if width >= u32::BITS {
            return Err(BitError::InvalidRotatorWidth { width });
        }
        let scale = 360.0 / (1u32 << width) as f32;
        let mut component = || -> Result<f32> {
            Ok(if self.read_bit()? {
                self.read_bits(width)? as f32 * scale
            } else {
                0.0
            })
        };
        Ok([component()?, component()?, component()?])
    }

    /// Consume the signed length and check both the byte cap and the
    /// remaining window. On a length error only the prefix has been read.
    fn fstring_size<const TERMINATED: bool>(&mut self, max_bytes: i64) -> Result<(u64, bool)> {
        let start = self.position();
        let raw = i64::from(self.read_i32()?);
        let utf16 = raw < 0;
        // An i32 length is at most 2^31 units, so neither product overflows.
        let units = raw.unsigned_abs();
        let byte_len = if utf16 { units * 2 } else { units };
        if max_bytes < 0 || byte_len > max_bytes as u64 || byte_len * 8 > self.bits_remaining() {
            return Err(BitError::InvalidLength {
                position: start,
                length: raw,
            });
        }
        if TERMINATED && byte_len != 0 {
            let mut probe = self.clone();
            let unit_bits = if utf16 { 16 } else { 8 };
            probe.skip_bits(byte_len * 8 - u64::from(unit_bits))?;
            if probe.read_bits(unit_bits)? != 0 {
                // Like a bad encoding, a missing NUL consumes the body.
                self.cursor = probe.cursor;
                return Err(BitError::InvalidString { position: start });
            }
        }
        Ok((byte_len, utf16))
    }

    /// Read an Unreal `FString`. A positive length counts UTF-8 bytes and a
    /// negative one counts UTF-16 units. A trailing null is stripped if present.
    #[cfg(feature = "alloc")]
    pub fn read_fstring(&mut self, max_bytes: i64) -> Result<String> {
        self.read_string::<false>(max_bytes)
    }

    /// Read an `FString` whose last declared unit must be NUL. A zero
    /// length is an empty string. A missing NUL consumes the declared
    /// body and reports [`BitError::InvalidString`] at the length prefix.
    #[cfg(feature = "alloc")]
    pub fn read_terminated_fstring(&mut self, max_bytes: i64) -> Result<String> {
        self.read_string::<true>(max_bytes)
    }

    #[cfg(feature = "alloc")]
    fn read_string<const TERMINATED: bool>(&mut self, max_bytes: i64) -> Result<String> {
        let start = self.position();
        let (byte_len, utf16) = self.fstring_size::<TERMINATED>(max_bytes)?;
        if byte_len == 0 {
            return Ok(String::new());
        }
        let bad = BitError::InvalidString { position: start };
        // Byte-aligned strings (every checkpoint FString) decode straight from
        // the borrowed bytes: no temporary buffer, no copy.
        let abs = self.cursor;
        if abs & 7 == 0 {
            let byte_index = (abs >> 3) as usize;
            let bytes = &self.data[byte_index..byte_index + byte_len as usize];
            self.cursor += byte_len * 8;
            return decode_fstring_bytes(bytes, utf16, bad);
        }
        // Fits `usize`: the bytes lie inside the remaining window, in `data`.
        let mut bytes = alloc::vec![0; byte_len as usize];
        self.copy_bits_to(&mut bytes, byte_len * 8)?;
        if utf16 {
            decode_fstring_bytes(&bytes, true, bad)
        } else {
            if bytes.last() == Some(&0) {
                bytes.pop();
            }
            String::from_utf8(bytes).map_err(|_| bad)
        }
    }

    /// Validate and consume one `FString` without allocating. The byte cap,
    /// optional trailing null, error positions and cursor match `read_fstring`.
    /// An invalid encoding still consumes the entire declared payload.
    pub fn validate_fstring(&mut self, max_bytes: i64) -> Result<()> {
        self.validate_string::<false>(max_bytes)
    }

    /// Check and consume the same bytes as `read_terminated_fstring`
    /// without allocating, including the NUL for every nonzero length.
    pub fn validate_terminated_fstring(&mut self, max_bytes: i64) -> Result<()> {
        self.validate_string::<true>(max_bytes)
    }

    fn validate_string<const TERMINATED: bool>(&mut self, max_bytes: i64) -> Result<()> {
        let bad = BitError::InvalidString {
            position: self.position(),
        };
        let (byte_len, utf16) = self.fstring_size::<TERMINATED>(max_bytes)?;
        let mut body = self.sub_reader(byte_len * 8)?;
        // A final null is valid in either encoding and need not be stripped.
        if utf16 {
            // The checked body contains a whole number of 16-bit units.
            let units = core::iter::from_fn(|| body.read_u16().ok());
            return char::decode_utf16(units)
                .all(|ch| ch.is_ok())
                .then_some(())
                .ok_or(bad);
        }
        if body.start_bit & 7 == 0 {
            let start = (body.start_bit >> 3) as usize;
            return core::str::from_utf8(&body.data[start..start + byte_len as usize])
                .map(|_| ())
                .map_err(|_| bad);
        }

        // Unaligned strings use a fixed scratch buffer, even for large caps.
        let mut scratch = [0; 256];
        while !body.at_end() {
            let n = ((body.bits_remaining() / 8) as usize).min(scratch.len());
            body.copy_bits_to(&mut scratch, n as u64 * 8)?;
            if let Err(err) = core::str::from_utf8(&scratch[..n]) {
                if body.at_end() || err.error_len().is_some() {
                    return Err(bad);
                }
                // A code point straddles buffers. Re-read its one to three
                // leading bytes with the continuation in the next buffer.
                body.cursor -= (n - err.valid_up_to()) as u64 * 8;
            }
        }
        Ok(())
    }

    /// Compare the entire unread window with a packed copy without moving
    /// the cursor. Require the exact bit count, byte count and zero padding.
    #[inline]
    #[must_use]
    pub fn matches_remaining(&self, bytes: &[u8], bits: u64) -> bool {
        if self.bits_remaining() != bits || bytes.len() as u64 != bits.div_ceil(8) {
            return false;
        }
        let start = (self.cursor >> 3) as usize;
        let offset = (self.cursor & 7) as u32;
        if offset == 0 {
            let source = &self.data[start..start + bytes.len()];
            let full = (bits / 8) as usize;
            return source[..full] == bytes[..full]
                && (bits % 8 == 0 || source[full] & ((1 << (bits % 8)) - 1) == bytes[full]);
        }
        let (whole, tail) = bytes.split_at((bits / 64) as usize * 8);
        let end = start + whole.len();
        let mut mismatch = 0;
        for (value, word) in
            unaligned_words(&self.data[start..=end], offset).zip(whole.chunks_exact(8))
        {
            mismatch |= value ^ u64::from_le_bytes(word.try_into().expect("whole word"));
        }
        mismatch == 0
            && (tail.is_empty()
                || self.bits_at(end, offset, (bits % 64) as u32).to_le_bytes()[..tail.len()]
                    == *tail)
    }

    /// Copy `count` bits into `dst`, LSB-first, and advance past them.
    /// Zero-fill the last byte's padding and leave later bytes untouched.
    #[inline]
    pub fn copy_bits_to(&mut self, dst: &mut [u8], count: u64) -> Result<()> {
        if (dst.len() as u64) < count.div_ceil(8) {
            return Err(BitError::InvalidBitLength {
                requested: count,
                available: (dst.len() as u64).saturating_mul(8),
            });
        }
        self.need(count)?;
        if count == 0 {
            return Ok(());
        }
        // Fits `usize`: `dst` holds that many bytes.
        let byte_count = count.div_ceil(8) as usize;

        let abs = self.cursor;
        self.cursor += count;
        let byte = (abs >> 3) as usize;
        let off = (abs & 7) as u32;
        let dst = &mut dst[..byte_count];
        if off == 0 {
            dst.copy_from_slice(&self.data[byte..byte + byte_count]);
            if count % 8 != 0 {
                dst[byte_count - 1] &= (1 << (count % 8)) - 1;
            }
            return Ok(());
        }

        let (words, tail) = dst.split_at_mut((count / 64) as usize * 8);
        let end = byte + words.len();
        for (out, value) in words
            .chunks_exact_mut(8)
            .zip(unaligned_words(&self.data[byte..=end], off))
        {
            out.copy_from_slice(&value.to_le_bytes());
        }
        if !tail.is_empty() {
            // The same bounded load as read_bits also clears the padding.
            let word = self.bits_at(end, off, (count % 64) as u32);
            tail.copy_from_slice(&word.to_le_bytes()[..tail.len()]);
        }
        Ok(())
    }

    /// Borrow a window over the next `count` bits and advance past it.
    #[inline]
    pub fn sub_reader(&mut self, count: u64) -> Result<BitReader<'a>> {
        self.need(count)?;
        let child = BitReader {
            data: self.data,
            start_bit: self.cursor,
            cursor: self.cursor,
            end: self.cursor + count,
        };
        self.cursor = child.end;
        Ok(child)
    }

    /// Skip `count` bits.
    #[inline]
    pub fn skip_bits(&mut self, count: u64) -> Result<()> {
        self.need(count)?;
        self.cursor += count;
        Ok(())
    }

    /// Skip the rest of the window.
    #[inline]
    pub fn skip_remaining(&mut self) {
        self.cursor = self.end;
    }
}

// Each unaligned word spans nine bytes. The two loads overlap by
// seven bytes whose bits coincide after shifting.
#[inline]
fn unaligned_words(input: &[u8], off: u32) -> impl Iterator<Item = u64> {
    debug_assert!((1..8).contains(&off));
    let high = input[1..].chunks_exact(8);
    input.chunks_exact(8).zip(high).map(move |(lo, hi)| {
        let lo = u64::from_le_bytes(lo.try_into().expect("whole word"));
        let hi = u64::from_le_bytes(hi.try_into().expect("whole word"));
        (lo >> off) | (hi << (8 - off))
    })
}

#[inline]
fn sign_extend(raw: u64, count: u32) -> i64 {
    let sign = 1u64 << (count - 1);
    (raw ^ sign).wrapping_sub(sign) as i64
}

/// Load the final full word and shift out bytes before the requested one.
/// Keeping this out of line avoids taking the hot reader's address.
#[inline(never)]
fn load_u64_padded(data: &[u8], byte: usize) -> u64 {
    debug_assert!(byte + 8 > data.len(), "the caller found a whole word");
    let Some(last) = data.last_chunk::<8>() else {
        return data
            .get(byte..)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .fold(0, |word, (i, &b)| word | u64::from(b) << (8 * i));
    };
    if byte >= data.len() {
        return 0;
    }
    // `byte` is past `data.len() - 8` here, so the shift is 8..=56.
    let shift = (byte + 8 - data.len()) * 8;
    u64::from_le_bytes(*last) >> shift
}

/// The low `count` bits set, including the full-width case.
#[inline]
const fn mask_u64(count: u32) -> u64 {
    debug_assert!(count >= 1 && count <= 64, "mask width must be 1..=64");
    u64::MAX >> (64 - count)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pseudo-random bytes: constant ones hide shift and mask mistakes.
    fn pattern(len: u32) -> Vec<u8> {
        (0..len)
            .map(|i| (i.wrapping_mul(97) as u8) ^ 0x99)
            .collect()
    }

    /// Bit `i` of `data`, by the module doc's definition.
    fn bit(data: &[u8], i: u64) -> u8 {
        (data[(i >> 3) as usize] >> (i & 7)) & 1
    }

    /// One bit at a time: a reference with none of the fast reader's folding
    /// (aligned or not, one word or two, padded tail), covering `(offset,
    /// width)` pairs a replay corpus never hits.
    fn reference_bits(data: &[u8], start: u64, count: u32) -> u64 {
        let mut value = 0u64;
        for i in 0..count {
            value |= u64::from(bit(data, start + u64::from(i))) << i;
        }
        value
    }

    #[test]
    fn read_bits_matches_the_reference_at_every_offset_and_width() {
        let data = pattern(40);
        for off in 0..8u64 {
            for count in 0..=64u32 {
                let mut r = BitReader::new(&data);
                r.skip_bits(off).unwrap();
                assert_eq!(
                    r.read_bits(count).unwrap(),
                    reference_bits(&data, off, count),
                    "off={off} count={count}"
                );
                assert_eq!(r.position(), off + u64::from(count));
            }
        }
    }

    #[test]
    fn signed_reads_match_arithmetic_shift_across_all_widths() {
        for data in [pattern(10), vec![0xff; 10], vec![0; 10]] {
            for offset in 0..8 {
                for width in 0..=64 {
                    let mut r = BitReader::new(&data);
                    r.skip_bits(offset).unwrap();
                    let raw = reference_bits(&data, offset, width);
                    let expected = if width == 0 {
                        0
                    } else {
                        ((raw << (64 - width)) as i64) >> (64 - width)
                    };
                    assert_eq!(r.read_signed_bits(width), Ok(expected));
                    assert_eq!(r.position(), offset + u64::from(width));
                }
            }
        }
        let mut r = BitReader::new(&[]);
        assert_eq!(
            r.read_signed_bits(65),
            Err(BitError::InvalidReadWidth { count: 65 })
        );
        assert!(matches!(r.read_signed_bits(1), Err(BitError::Eof { .. })));
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn read_bits_is_exact_where_the_buffer_runs_out() {
        // The padded `load_u64` path: its zeros must never reach the value.
        let data = pattern(40);
        let total = (data.len() as u64) * 8;
        for count in 1..=64u32 {
            let start = total - u64::from(count);
            let mut r = BitReader::new(&data);
            r.skip_bits(start).unwrap();
            assert_eq!(
                r.read_bits(count).unwrap(),
                reference_bits(&data, start, count),
                "count={count}"
            );
            assert!(r.at_end());
        }
    }

    #[test]
    fn read_bits_is_exact_in_a_buffer_smaller_than_one_word() {
        // Every load is padded, and the window ends mid-byte.
        let data = [0xBFu8, 0x5C, 0xE1];
        for bit_len in 1..=24u64 {
            for off in 0..8u64.min(bit_len) {
                let width = (bit_len - off) as u32;
                let mut r = BitReader::with_bit_len(&data, bit_len).unwrap();
                r.skip_bits(off).unwrap();
                assert_eq!(
                    r.read_bits(width).unwrap(),
                    reference_bits(&data, off, width),
                    "bit_len={bit_len} off={off}"
                );
                assert!(r.read_bit().is_err());
            }
        }
    }

    #[test]
    fn copies_match_single_bits_across_word_boundaries_and_short_windows() {
        // Start at unaligned byte addresses too. Exercise slices ending at
        // the final bit, including tails of 57..63 bits that span two words.
        for bytes in [1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 65, 257, 4097] {
            let data = pattern(bytes + 5);
            let data = &data[5..];
            for off in 0..8 {
                let available = u64::from(bytes) * 8 - off;
                let mut reference = vec![0u8; bytes as usize];
                for i in 0..available {
                    reference[(i / 8) as usize] |= bit(data, off + i) << (i % 8);
                }
                let lengths =
                    (0..=available.min(512)).chain(available.saturating_sub(70)..=available);
                for n in lengths {
                    let mut outer = BitReader::new(data);
                    outer.skip_bits(off).unwrap();
                    let mut input = outer.sub_reader(n).unwrap();
                    let len = n.div_ceil(8) as usize;
                    let mut guarded = vec![0xa5; len + 4];
                    let dst = &mut guarded[1..];
                    assert!(matches!(
                        input.copy_bits_to(dst, n + 1),
                        Err(BitError::Eof { .. })
                    ));
                    assert_eq!(input.position(), 0);
                    assert!(dst.iter().all(|&v| v == 0xa5));
                    let window = input.clone();
                    input.copy_bits_to(dst, n).unwrap();
                    assert!(window.matches_remaining(&dst[..len], n));
                    assert_eq!(window.position(), 0);
                    assert!(!window.matches_remaining(&dst[..len], n + 1));
                    assert!(!window.matches_remaining(&dst[..len + 1], n));
                    if len > 0 {
                        assert!(!window.matches_remaining(&dst[..len - 1], n));
                        // Flips a payload bit for whole bytes, a padding bit otherwise.
                        dst[len - 1] ^= 0x80;
                        assert!(!window.matches_remaining(&dst[..len], n));
                        dst[len - 1] ^= 0x80;
                    }
                    let full = (n / 8) as usize;
                    assert_eq!(&dst[..full], &reference[..full]);
                    if full != len {
                        assert_eq!(dst[full], reference[full] & ((1 << (n % 8)) - 1));
                    }
                    assert_eq!(&dst[len..], &[0xa5; 3]);
                    assert_eq!(guarded[0], 0xa5);
                    assert!(input.at_end());
                    assert_eq!(outer.position(), off + n);
                }
            }
        }
    }

    #[test]
    fn copy_bits_to_matches_the_reference_and_stays_inside_byte_count() {
        let data = pattern(64);
        for off in 0..8u64 {
            // 0 is a production input (a zero-bit field payload), and the one
            // count that must not touch `pos` or the window arithmetic.
            for count in [0u64, 1, 7, 8, 9, 63, 64, 65, 71, 72, 127, 128, 200] {
                let byte_count = count.div_ceil(8) as usize;
                // Guard bytes past `byte_count` catch a loop that overruns.
                let mut dst = vec![0xAAu8; byte_count + 4];
                let mut r = BitReader::new(&data);
                r.skip_bits(off).unwrap();
                r.copy_bits_to(&mut dst, count).unwrap();

                for i in 0..count {
                    assert_eq!(
                        bit(&dst, i),
                        bit(&data, off + i),
                        "off={off} count={count} bit={i}"
                    );
                }

                // Padding above `count` must be zero; see `copy_bits_to`.
                let pad = (byte_count as u64) * 8 - count;
                if pad > 0 {
                    assert_eq!(
                        dst[byte_count - 1] >> (8 - pad),
                        0,
                        "off={off} count={count}"
                    );
                }
                assert!(
                    dst[byte_count..].iter().all(|&b| b == 0xAA),
                    "off={off} count={count} wrote past byte_count"
                );
                assert_eq!(r.position(), off + count);
            }
        }
    }

    #[test]
    fn copy_bits_to_is_exact_up_to_the_last_bit_of_the_buffer() {
        // Ending flush with the buffer forces the padded load on the final word.
        let data = pattern(37);
        let total = (data.len() as u64) * 8;
        for count in [1u64, 8, 33, 64, 65, 128, 200] {
            let start = total - count;
            let byte_count = count.div_ceil(8) as usize;
            let mut dst = vec![0xAAu8; byte_count + 4];
            let mut r = BitReader::new(&data);
            r.skip_bits(start).unwrap();
            r.copy_bits_to(&mut dst, count).unwrap();
            for i in 0..count {
                assert_eq!(bit(&dst, i), bit(&data, start + i), "count={count} bit={i}");
            }
            assert!(
                dst[byte_count..].iter().all(|&b| b == 0xAA),
                "count={count}"
            );
        }
    }

    #[test]
    fn copy_bits_to_reports_a_small_destination_before_the_stream() {
        // A wrongly sized `dst` is a call-site bug: it must be reported ahead
        // of the recoverable Eof the short stream would also give.
        let data = [0xFFu8];
        let mut r = BitReader::new(&data);
        let mut dst = [0u8; 1];
        assert_eq!(
            r.copy_bits_to(&mut dst, 64).unwrap_err(),
            BitError::InvalidBitLength {
                requested: 64,
                available: 8,
            }
        );
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn reads_least_significant_bit_first() {
        let data = [0b1010_0101u8];
        let mut r = BitReader::new(&data);
        let bits: Vec<bool> = (0..8).map(|_| r.read_bit().unwrap()).collect();
        assert_eq!(
            bits,
            vec![true, false, true, false, false, true, false, true]
        );
        assert!(r.at_end());
    }

    #[test]
    fn eof_is_reported_not_padded() {
        let data = [0xFFu8];
        let mut r = BitReader::new(&data);
        r.skip_bits(6).unwrap();
        let err = r.read_bits(8).unwrap_err();
        assert_eq!(
            err,
            BitError::Eof {
                position: 6,
                length: 8,
                requested: 8
            }
        );
    }

    #[test]
    fn int_packed_reads_7_bit_chunks_little_endian_from_the_bit_position() {
        // (bytes, bits skipped, value, end). 300 is chunk 44 (with the
        // continuation bit), then 2; the last row starts mid-byte.
        for (data, skip, value, end) in [
            (vec![0x3F << 1], 0, 0x3F, 8),
            (vec![(44u8 << 1) | 1, 2 << 1], 0, 300, 16),
            (vec![0x3F << 2, 0], 1, 0x3F, 9),
        ] {
            let mut r = BitReader::new(&data);
            r.skip_bits(skip).unwrap();
            assert_eq!(r.read_int_packed().unwrap(), value, "{data:?}");
            assert_eq!(r.position(), end, "{data:?}");
        }
    }

    #[test]
    fn int_packed_rejects_a_fifth_chunk_that_overflows_u32() {
        // Four empty continuation chunks, then 16 at shift 28 (see the method).
        let data = [0x01u8, 0x01, 0x01, 0x01, 0x20];
        let mut r = BitReader::new(&data);
        assert_eq!(
            r.read_int_packed().unwrap_err(),
            BitError::IntPackedOverflow { position: 0 }
        );
    }

    #[test]
    fn int_packed_runaway_outranks_overflow() {
        // The fifth byte both continues and overflows; callers classify blocks
        // by error shape, so the runaway must win.
        let data = [0xFFu8; 8];
        let mut r = BitReader::new(&data);
        assert_eq!(
            r.read_int_packed().unwrap_err(),
            BitError::MalformedIntPacked { position: 0 }
        );
        assert_eq!(r.position(), 40, "all five bytes are still consumed");
    }

    #[test]
    fn int_packed_accepts_the_largest_representable_fifth_chunk() {
        // u32::MAX: four 0x7F chunks and a fifth of 15, the widest a real
        // encoder emits.
        let data = [0xFFu8, 0xFF, 0xFF, 0xFF, 15 << 1];
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_int_packed().unwrap(), u32::MAX);
        assert_eq!(r.position(), 40);
    }

    /// The byte loop as it was before the register path, written out
    /// independently of the production one.
    fn reference_int_packed(r: &mut BitReader<'_>) -> Result<u32> {
        let start = r.position();
        let mut value = 0u32;
        for i in 0..5u32 {
            let byte = r.read_bits(8)? as u8;
            if i == 4 {
                if byte & 1 != 0 {
                    return Err(BitError::MalformedIntPacked { position: start });
                }
                if u32::from(byte >> 1) > 15 {
                    return Err(BitError::IntPackedOverflow { position: start });
                }
                return Ok(value | (u32::from(byte >> 1) << 28));
            }
            value |= u32::from(byte >> 1) << (7 * i);
            if byte & 1 == 0 {
                return Ok(value);
            }
        }
        unreachable!()
    }

    /// Write `count` low bits of `value` LSB-first at absolute bit `at`.
    fn put_bits(buf: &mut [u8], at: u64, value: u64, count: u32) {
        for i in 0..count {
            if (value >> i) & 1 != 0 {
                let abs = at + u64::from(i);
                buf[(abs >> 3) as usize] |= 1 << (abs & 7);
            }
        }
    }

    /// `value` as Unreal writes it: 7-bit chunks, continuation bit first.
    fn encode_int_packed(value: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut rest = value;
        loop {
            let chunk = (rest & 0x7F) as u8;
            rest >>= 7;
            out.push((chunk << 1) | u8::from(rest != 0));
            if rest == 0 {
                return out;
            }
        }
    }

    /// Both readers must agree on result and final position.
    #[track_caller]
    fn assert_int_packed_matches(data: &[u8], skip: u64, bit_len: u64) {
        let mut fast = BitReader::with_bit_len(data, bit_len).unwrap();
        fast.skip_bits(skip).unwrap();
        let mut slow = fast.clone();
        let mut strict = fast.clone();
        let got = fast.read_int_packed();
        let want = reference_int_packed(&mut slow);
        let minimal = want.clone().map(|value| {
            let bytes = encode_int_packed(value).len();
            (slow.position() - skip == bytes as u64 * 8).then_some(value)
        });
        assert_eq!(
            strict.read_minimal_int_packed(),
            minimal,
            "{data:02x?} skip {skip} len {bit_len}"
        );
        assert_eq!(strict.position(), slow.position());
        assert_eq!(got, want, "{data:02x?} skip {skip} len {bit_len}");
        assert_eq!(
            fast.position(),
            slow.position(),
            "{data:02x?} skip {skip} len {bit_len}"
        );
    }

    #[test]
    fn packed_field_headers_match_two_reads_at_every_alignment_and_truncation() {
        fn reference(reader: &mut BitReader<'_>) -> Result<Option<(u32, u32)>> {
            match reference_int_packed(reader)? {
                0 => Ok(None),
                encoded => Ok(Some((encoded - 1, reference_int_packed(reader)?))),
            }
        }

        let mut headers = vec![
            vec![3, 0, 1, 0], // Noncanonical one and zero.
            vec![0xff; 5],
            vec![2, 0xff, 0xff, 0xff, 0xff, 32],
        ];
        for handle in [0, 1, 127, 128, u32::MAX] {
            for width in [0, 1, 127, 128, 341, 16_383, 16_384, u32::MAX] {
                let mut header = encode_int_packed(handle);
                header.extend(encode_int_packed(width));
                header.extend([0xff, 0x85, 0]);
                headers.push(header);
            }
        }
        for header in headers {
            for offset in 0..8 {
                let mut data = vec![0; header.len() + 1];
                for (i, &byte) in header.iter().enumerate() {
                    put_bits(&mut data, offset + 8 * i as u64, u64::from(byte), 8);
                }
                let mut prefixed = pattern(8);
                prefixed.extend_from_slice(&data);
                for bits in 0..=header.len() as u64 * 8 {
                    // Compare a logical cut with the shortest backing slice.
                    // A prefix also exercises the final-word padding path.
                    let end = (offset + bits).div_ceil(8) as usize;
                    for (backing, start) in [
                        (&data[..], offset),
                        (&data[..end], offset),
                        (&prefixed[..8 + end], 64 + offset),
                    ] {
                        let mut parent = BitReader::new(backing);
                        parent.skip_bits(start).unwrap();
                        let mut fast = parent.sub_reader(bits).unwrap();
                        let mut slow = fast.clone();
                        assert_eq!(
                            fast.read_packed_field_header(),
                            reference(&mut slow),
                            "{header:?} offset {offset} length {bits} backing {}",
                            backing.len()
                        );
                        assert_eq!(fast.position(), slow.position());
                    }
                }
            }
        }
    }

    #[test]
    fn int_packed_register_path_decodes_every_length_at_every_bit_offset() {
        let values = [
            0u32,
            1,
            63,
            127,
            128,
            300,
            16_383,
            16_384,
            2_097_151,
            2_097_152,
            268_435_455,
            268_435_456,
            0x7FFF_FFFF,
            u32::MAX,
        ];
        for value in values {
            let encoded = encode_int_packed(value);
            let expect_len = match value {
                0..=127 => 1,
                128..=16_383 => 2,
                16_384..=2_097_151 => 3,
                2_097_152..=268_435_455 => 4,
                _ => 5,
            };
            assert_eq!(encoded.len(), expect_len, "{value}");
            for offset in 0..8u64 {
                // Exercise both padded loads and a full backing word.
                for tail in 0..=8usize {
                    let bits = encoded.len() * 8;
                    let mut buf = vec![0u8; (offset as usize + bits).div_ceil(8) + tail];
                    for (i, byte) in encoded.iter().enumerate() {
                        put_bits(&mut buf, offset + 8 * i as u64, u64::from(*byte), 8);
                    }
                    let full = buf.len() as u64 * 8;
                    let mut r = BitReader::new(&buf);
                    r.skip_bits(offset).unwrap();
                    assert_eq!(r.read_int_packed(), Ok(value), "{value} @{offset}");
                    assert_eq!(r.position(), offset + bits as u64, "{value} @{offset}");
                    assert_int_packed_matches(&buf, offset, full);
                }
            }
        }
    }

    #[test]
    fn int_packed_register_path_is_exact_at_every_truncation() {
        // Cut every encoding at every bit offset. EOF must request 8 bits
        // at the first incomplete byte, with all preceding bytes consumed.
        for value in [5u32, 300, 70_000, 20_000_000, u32::MAX] {
            let encoded = encode_int_packed(value);
            for offset in 0..8u64 {
                let mut buf = vec![0u8; (offset as usize + encoded.len() * 8).div_ceil(8) + 8];
                for (i, byte) in encoded.iter().enumerate() {
                    put_bits(&mut buf, offset + 8 * i as u64, u64::from(*byte), 8);
                }
                for bit_len in offset..=buf.len() as u64 * 8 {
                    assert_int_packed_matches(&buf, offset, bit_len);
                }
            }
        }
        let mut r = BitReader::with_bit_len(&[0xFF; 8], 36).unwrap();
        assert_eq!(
            r.read_int_packed(),
            Err(BitError::Eof {
                position: 32,
                length: 36,
                requested: 8
            })
        );
    }

    #[test]
    fn int_packed_register_path_keeps_malformed_and_overflow_errors() {
        for offset in 0..8u64 {
            for (tail, want) in [
                (
                    0x20u8,
                    Some(BitError::IntPackedOverflow { position: offset }),
                ),
                (
                    0x21,
                    Some(BitError::MalformedIntPacked { position: offset }),
                ),
                (
                    0xFF,
                    Some(BitError::MalformedIntPacked { position: offset }),
                ),
                (0x1E, None),
                (
                    0x1F,
                    Some(BitError::MalformedIntPacked { position: offset }),
                ),
            ] {
                let mut buf = vec![0u8; 8];
                for i in 0..4u64 {
                    put_bits(&mut buf, offset + 8 * i, 0x01, 8);
                }
                put_bits(&mut buf, offset + 32, u64::from(tail), 8);
                let mut r = BitReader::new(&buf);
                r.skip_bits(offset).unwrap();
                let got = r.read_int_packed();
                match want {
                    Some(err) => assert_eq!(got, Err(err), "tail {tail:#x} @{offset}"),
                    None => assert_eq!(got, Ok(15 << 28), "tail {tail:#x} @{offset}"),
                }
                assert_eq!(r.position(), offset + 40, "tail {tail:#x} @{offset}");
                assert_int_packed_matches(&buf, offset, 64);
            }
        }
    }

    #[test]
    fn int_packed_register_path_matches_the_byte_loop_on_arbitrary_bytes() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..4_000 {
            let len = (next() % 14) as usize;
            let mut buf: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            // Bias toward long continuation runs, which reach the fifth byte.
            if next() % 2 == 0 {
                for byte in &mut buf {
                    *byte |= 1;
                }
            }
            let full = buf.len() as u64 * 8;
            for offset in 0..8u64.min(full) {
                for bit_len in [full, full.saturating_sub(3), offset + 39, offset + 40] {
                    if (offset..=full).contains(&bit_len) {
                        assert_int_packed_matches(&buf, offset, bit_len);
                    }
                }
            }
        }
    }

    #[test]
    fn serialized_int_spends_log2_bits_then_maybe_one_more() {
        // max 4: 2 bits, and every value + 4 >= 4, so no third bit.
        let data = [0b11u8];
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_serialized_int(4).unwrap(), 3);
        assert_eq!(r.position(), 2);

        // max 5: 2 bits read 0, and 0 + 4 < 5, so a third bit raises it to 4.
        let data = [0b100u8];
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_serialized_int(5).unwrap(), 4);
        assert_eq!(r.position(), 3);
    }

    #[test]
    fn serialized_int_maximum_excludes_only_the_all_ones_value() {
        for (bytes, expected, bits) in [
            ([0xff; 4], i32::MAX as u32, 31),
            ((u32::MAX - 1).to_le_bytes(), u32::MAX - 1, 32),
            ((1u32 << 31).to_le_bytes(), 1u32 << 31, 32),
        ] {
            let mut r = BitReader::new(&bytes);
            assert_eq!(r.read_serialized_int(u32::MAX), Ok(expected));
            assert_eq!(r.position(), bits);
        }
    }

    #[test]
    fn serialized_int_max_one_consumes_nothing() {
        let data = [0xFFu8];
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_serialized_int(1).unwrap(), 0);
        assert_eq!(r.position(), 0);
    }

    #[test]
    fn serialized_int_rejects_zero_max() {
        let data = [0xFFu8];
        let mut r = BitReader::new(&data);
        assert_eq!(
            r.read_serialized_int(0).unwrap_err(),
            BitError::InvalidSerializedIntMax { max: 0 }
        );
    }

    #[test]
    fn vectors_match_the_wire_and_stop_at_every_truncated_window() {
        for offset in 0..8u64 {
            for header in 0..128u32 {
                let mut data = pattern(32);
                for i in 0..7 {
                    let at = offset as usize + i;
                    let mask = 1 << (at % 8);
                    data[at / 8] &= !mask;
                    if header & (1 << i) != 0 {
                        data[at / 8] |= mask;
                    }
                }
                let width = match header {
                    0 => 32,
                    64 => 64,
                    _ => header & 63,
                };
                let size = 7 + 3 * u64::from(width);
                let expected = [0, 1, 2].map(|i| {
                    let raw = reference_bits(&data, offset + 7 + i * u64::from(width), width);
                    match header {
                        0 => f64::from(f32::from_bits(raw as u32)),
                        64 => f64::from_bits(raw),
                        _ => {
                            let shift = 64 - width;
                            let signed = ((raw << shift) as i64) >> shift;
                            signed as f64 / if header < 64 { 1.0 } else { 100.0 }
                        }
                    }
                });
                // Exercise both the full backing slice and a physical tail.
                let end = (offset + size).div_ceil(8) as usize;
                for bytes in [&data[..], &data[..end]] {
                    let mut parent = BitReader::new(bytes);
                    parent.skip_bits(offset).unwrap();
                    let mut r = parent.sub_reader(size).unwrap();
                    let mut checked = r.clone();
                    let got = r.read_quantized_vector(100).unwrap();
                    assert_eq!(
                        checked.read_quantized_vector_for_f32(100),
                        if expected.iter().all(|&v| (v as f32).is_finite()) {
                            Ok(expected)
                        } else {
                            Err(BitError::InvalidVectorComponent { position: 0 })
                        }
                    );
                    assert!(checked.at_end());
                    assert_eq!(got.map(f64::to_bits), expected.map(f64::to_bits));
                    assert_eq!(r.position(), size);
                }
                // A short packed triple fails atomically. Wide vectors
                // retain the preceding complete components on failure.
                let step = if width <= 21 {
                    size - 7
                } else {
                    u64::from(width)
                };
                let mut parent = BitReader::new(&data);
                parent.skip_bits(offset).unwrap();
                for length in 0..size {
                    let mut r = parent.clone().sub_reader(length).unwrap();
                    let (position, requested) = if length < 7 {
                        (0, 7)
                    } else {
                        (7 + (length - 7) / step * step, step)
                    };
                    assert_eq!(
                        r.read_quantized_vector(100),
                        Err(BitError::Eof {
                            position,
                            length,
                            requested
                        }),
                        "header={header} offset={offset} length={length}",
                    );
                    assert_eq!(r.position(), position);
                }
            }
        }
    }

    #[test]
    fn checked_vector_reports_the_header_and_preserves_full_double_precision() {
        for y in [f64::NAN, f64::NEG_INFINITY, f64::MAX, f64::from(f32::MAX)] {
            let mut data = [0u8; 25];
            data[0] = 64 << 1;
            let expected = [1.0 + f64::EPSILON, y, -1.0];
            for (chunk, value) in data[1..].chunks_exact_mut(8).zip(expected) {
                chunk.copy_from_slice(&value.to_le_bytes());
            }
            let mut r = BitReader::new(&data);
            r.skip_bits(1).unwrap();
            let raw = r.clone().read_quantized_vector(10).unwrap();
            assert_eq!(raw.map(f64::to_bits), expected.map(f64::to_bits));
            let checked = r.read_quantized_vector_for_f32(10);
            if (y as f32).is_finite() {
                assert_eq!(checked, Ok(expected));
            } else {
                assert_eq!(
                    checked,
                    Err(BitError::InvalidVectorComponent { position: 1 })
                );
            }
            assert!(r.at_end());
        }
    }

    #[test]
    fn component_bits_of_63_reads_all_189_declared_bits() {
        // Header 63 (the widest width), then 1, -1 and -2^62 from bits 7, 70
        // and 133, each 63 bits.
        let mut data = [0u8; 25];
        data[0] = 0xBF; // 0b011_1111, then bit 0 of the 1
        data[8] = 0xC0; // the -1 from bit 70 ...
        data[9..16].fill(0xFF);
        data[16] = 0x1F; // ... to bit 132
        data[24] = 0x08; // bit 195, the sign bit of -2^62
        let mut r = BitReader::with_bit_len(&data, 196).unwrap();
        let vector = r.read_quantized_vector(100).unwrap();
        assert_eq!(vector, [1.0, -1.0, -(2f64.powi(62))]);
        assert_eq!(r.position(), 7 + 189, "all three components must be read");
    }

    #[test]
    #[should_panic(expected = "component_bits must be 1..=63")]
    fn a_width_the_header_cannot_express_is_refused_even_without_debug_assertions() {
        let data = [0xFFu8; 32];
        let _ = BitReader::new(&data).read_quantized_components(64);
    }

    #[test]
    fn a_truncated_63_bit_vector_reports_eof_rather_than_a_zero_vector() {
        // Header 63, then 100 of the 189 component bits: the second one fails.
        let mut data = [0u8; 14];
        data[0] = 0x3F;
        let mut r = BitReader::with_bit_len(&data, 107).unwrap();
        assert_eq!(
            r.read_quantized_vector(100).unwrap_err(),
            BitError::Eof {
                position: 70,
                length: 107,
                requested: 63
            }
        );
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn fstring_utf8_strips_null() {
        let mut data = Vec::new();
        data.extend_from_slice(&4i32.to_le_bytes());
        data.extend_from_slice(b"abc\0");
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_fstring(1024).unwrap(), "abc");
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn fstring_utf16_uses_negative_length() {
        let mut data = Vec::new();
        data.extend_from_slice(&(-3i32).to_le_bytes());
        for u in ['h' as u16, 'i' as u16, 0u16] {
            data.extend_from_slice(&u.to_le_bytes());
        }
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_fstring(1024).unwrap(), "hi");
    }

    #[cfg(feature = "alloc")]
    fn unaligned(bytes: &[u8], offset: u64) -> (Vec<u8>, u64) {
        let width = bytes.len() as u64 * 8;
        let mut data = vec![0; (offset + width).div_ceil(8) as usize];
        for pos in 0..width {
            let at = pos + offset;
            data[(at >> 3) as usize] |= bit(bytes, pos) << (at & 7);
        }
        (data, offset + width)
    }

    #[cfg(feature = "alloc")]
    #[track_caller]
    fn read_checked(reader: &mut BitReader<'_>, cap: i64) -> Result<String> {
        let mut probe = reader.clone();
        let read = reader.read_fstring(cap);
        assert_eq!(probe.validate_fstring(cap), read.clone().map(drop));
        assert_eq!(probe.position(), reader.position());
        read
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn utf16_alignment_preserves_surrogates_terminators_and_error_positions() {
        for (units, expected) in [
            (
                &[0xd83d_u16, 0xde03, 0, 0x20ac, 0][..],
                Some("\u{1f603}\0\u{20ac}"),
            ),
            (&[0xd83d, 0xde03, 0, 0], Some("\u{1f603}\0")),
            (&[0x20ac, 0x20ac], Some("\u{20ac}\u{20ac}")),
            (&[0xd83d, 0], None),
            (&[0xdc00], None),
        ] {
            let mut bytes = (-(units.len() as i32)).to_le_bytes().to_vec();
            bytes.extend(units.iter().flat_map(|u| u.to_le_bytes()));
            for offset in 0..8 {
                let (data, bit_len) = unaligned(&bytes, offset);
                let mut reader = BitReader::with_bit_len(&data, bit_len).unwrap();
                reader.skip_bits(offset).unwrap();
                let read = read_checked(&mut reader, 1024);
                assert_eq!(
                    read,
                    expected
                        .map(String::from)
                        .ok_or(BitError::InvalidString { position: offset })
                );
                assert!(reader.at_end());
            }
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn utf8_alignment_preserves_terminators_errors_bounds_and_position() {
        for offset in 0..8u64 {
            for (payload, expected) in [
                (&b"abc\0"[..], Ok("abc")),
                (&b"abc"[..], Ok("abc")),
                (&b"a\0\0"[..], Ok("a\0")),
                ("h\u{e9}".as_bytes(), Ok("h\u{e9}")),
                (
                    &b"\xc3\x28"[..],
                    Err(BitError::InvalidString { position: offset }),
                ),
                // Cut inside a code point: no next scratch buffer completes it.
                (
                    &b"ab\xf0\x9f\x98"[..],
                    Err(BitError::InvalidString { position: offset }),
                ),
            ] {
                let mut wire = (payload.len() as i32).to_le_bytes().to_vec();
                wire.extend_from_slice(payload);
                let (data, bit_len) = unaligned(&wire, offset);
                let mut r = BitReader::with_bit_len(&data, bit_len).unwrap();
                r.skip_bits(offset).unwrap();
                let read = read_checked(&mut r, payload.len() as i64);
                assert_eq!(read, expected.map(String::from));
                assert_eq!(r.position(), bit_len);
                assert!(r.at_end());
            }
        }
        let mut wire = 3i32.to_le_bytes().to_vec();
        wire.extend_from_slice(b"abc");
        for (cap, bits) in [(2, 59), (3, 58)] {
            let (data, _) = unaligned(&wire, 3);
            let mut r = BitReader::with_bit_len(&data, bits).unwrap();
            r.skip_bits(3).unwrap();
            let read = read_checked(&mut r, cap);
            assert_eq!(
                read.unwrap_err(),
                BitError::InvalidLength {
                    position: 3,
                    length: 3
                }
            );
            assert_eq!(r.position(), 35);
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn validate_fstring_handles_code_points_across_scratch_boundaries() {
        for start in 253..=255 {
            let mut payload = vec![b'a'; start];
            payload.extend_from_slice("\u{1f603}".as_bytes());
            let cap = payload.len() as i64;
            for last in [0x83, b'!'] {
                *payload.last_mut().unwrap() = last;
                let mut wire = (cap as i32).to_le_bytes().to_vec();
                wire.extend_from_slice(&payload);
                for offset in 0..8 {
                    let (data, len) = unaligned(&wire, offset);
                    let mut reader = BitReader::with_bit_len(&data, len).unwrap();
                    reader.skip_bits(offset).unwrap();
                    assert_eq!(read_checked(&mut reader, cap).is_ok(), last == 0x83);
                }
            }
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn fstring_empty() {
        let data = 0i32.to_le_bytes();
        let mut r = BitReader::new(&data);
        assert_eq!(r.read_fstring(1024).unwrap(), "");
    }

    #[test]
    fn validation_checks_the_prefix_and_consumes_invalid_text_without_alloc() {
        for (length, cap) in [(0i32, -1), (i32::MIN, i64::MAX), (3, 2)] {
            let bytes = length.to_le_bytes();
            let mut reader = BitReader::new(&bytes);
            assert_eq!(
                reader.validate_fstring(cap),
                Err(BitError::InvalidLength {
                    position: 0,
                    length: i64::from(length),
                })
            );
            assert_eq!(reader.position(), 32);
        }
        for bytes in [[2, 0, 0, 0, 0xff, 0], [0xff, 0xff, 0xff, 0xff, 0, 0xd8]] {
            let mut reader = BitReader::new(&bytes);
            assert_eq!(
                reader.validate_fstring(2),
                Err(BitError::InvalidString { position: 0 })
            );
            assert!(reader.at_end());
        }
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn fstring_rejects_oversized_length() {
        let data = 1_000_000i32.to_le_bytes();
        let mut r = BitReader::new(&data);
        assert!(matches!(
            r.read_fstring(64).unwrap_err(),
            BitError::InvalidLength { .. }
        ));
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn fstring_rejects_declared_bytes_beyond_remaining_input_before_allocation() {
        let data = 1_000_000i32.to_le_bytes();
        let mut r = BitReader::new(&data);

        assert_eq!(
            r.read_fstring(1_000_000).unwrap_err(),
            BitError::InvalidLength {
                position: 0,
                length: 1_000_000,
            }
        );
        assert_eq!(r.position(), 32);
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn fstring_rejects_negative_maximum_even_for_empty_string() {
        let data = 0i32.to_le_bytes();
        let mut r = BitReader::new(&data);

        assert_eq!(
            r.read_fstring(-1).unwrap_err(),
            BitError::InvalidLength {
                position: 0,
                length: 0,
            }
        );
    }

    #[test]
    fn terminated_fstring_checks_the_length_before_the_last_unit() {
        let bytes = [2, 0, 0, 0, b'a', b'b'];
        for (cap, width) in [(1, 48), (2, 47)] {
            let mut reader = BitReader::with_bit_len(&bytes, width).unwrap();
            assert_eq!(
                reader.validate_terminated_fstring(cap),
                Err(BitError::InvalidLength {
                    position: 0,
                    length: 2
                })
            );
            assert_eq!(reader.position(), 32);
        }
        let mut reader = BitReader::new(&bytes);
        assert_eq!(
            reader.validate_terminated_fstring(2),
            Err(BitError::InvalidString { position: 0 })
        );
        assert!(reader.at_end());
    }

    #[cfg(feature = "alloc")]
    #[test]
    fn terminated_fstring_matches_validation_at_every_alignment() {
        for (length, body, expected) in [
            (0_i32, &[][..], Some("")),
            (2, &[b'a', 0], Some("a")),
            (2, &[0, 0], Some("\0")),
            (2, &[0xff, 0], None),
            (2, &[0, b'a'], None),
            (-2, &[b'a', 0, 0, 0], Some("a")),
            (-2, &[0, 0xd8, 0, 0], None),
            (-2, &[0, 0, 1, 0], None),
            (-2, &[0, 0, 0, 1], None),
        ] {
            let mut wire = length.to_le_bytes().to_vec();
            wire.extend_from_slice(body);
            wire.push(0xab);
            for offset in 0..8 {
                let (data, width) = unaligned(&wire, offset);
                let mut reader = BitReader::with_bit_len(&data, width).unwrap();
                reader.skip_bits(offset).unwrap();
                let mut check = reader.clone();
                let value = reader.read_terminated_fstring(4);
                assert_eq!(
                    value.as_deref(),
                    expected.ok_or(&BitError::InvalidString { position: offset })
                );
                assert_eq!(check.validate_terminated_fstring(4), value.map(drop));
                assert_eq!(check.position(), reader.position());
                assert_eq!(reader.read_u8(), Ok(0xab));
            }
        }
    }

    #[test]
    fn sub_reader_is_a_window_that_advances_the_parent() {
        let data = [0xFFu8, 0x00, 0xFF];
        let mut parent = BitReader::new(&data);
        let mut child = parent.sub_reader(12).unwrap();
        assert_eq!(child.len_bits(), 12);
        assert_eq!(parent.position(), 12);
        assert_eq!(child.read_bits(12).unwrap(), 0x0FF);
        assert!(child.at_end());
        // The child cannot see past its window even though the buffer continues.
        assert!(child.read_bit().is_err());
    }

    #[test]
    fn sub_reader_of_sub_reader_keeps_absolute_offset() {
        let data = [0x00u8, 0xFF, 0x00];
        let mut parent = BitReader::new(&data);
        parent.skip_bits(8).unwrap();
        let mut child = parent.sub_reader(8).unwrap();
        let mut grandchild = child.sub_reader(4).unwrap();
        assert_eq!(grandchild.read_bits(4).unwrap(), 0xF);
    }

    #[test]
    fn with_bit_len_does_not_panic_when_length_exceeds_input() {
        assert_eq!(
            BitReader::with_bit_len(&[0u8], 9).unwrap_err(),
            BitError::InvalidBitLength {
                requested: 9,
                available: 8,
            }
        );
    }
}
