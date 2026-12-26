use crate::decoder::Core;
use crate::decoder::pointer::Pointer;
use crate::ooz::error::{ErrorContext, Res, WithContext};

pub struct BitReader<const SRC: u8, const BACKWARD: bool = false> {
    /// |p| holds the current u8 and |p_end| the end of the buffer.
    pub p: Pointer<SRC>,
    pub p_end: Pointer<SRC>,
    /// Bits accumulated so far
    pub bits: u32,
    /// Next u8 will end up in the |bitpos| position in |bits|.
    pub bitpos: i32,
}

impl<const SRC: u8, const BACKWARD: bool> ErrorContext for BitReader<SRC, BACKWARD> {}

pub struct BitReader2<const SRC: u8> {
    pub p: Pointer<SRC>,
    pub p_end: Pointer<SRC>,
    pub bitpos: u32,
}

impl<const SRC: u8, const BACKWARD: bool> BitReader<SRC, BACKWARD> {
    pub fn new(source: &Core, start: Pointer<SRC>, end: Pointer<SRC>) -> Res<Self> {
        source.get_slice(start, end - start)?;
        let (p, p_end) = if BACKWARD { (end, start) } else { (start, end) };
        let mut bits = Self {
            p,
            p_end,
            bits: 0,
            bitpos: 24,
        };
        bits.refill(source)?;
        Ok(bits)
    }

    /// Keep at least 24 bits available. Lookahead past the declared
    /// window is zero-filled. Consumers check where the cursors meet.
    pub fn refill(&mut self, source: &Core) -> Res<()> {
        self.assert_le(self.bitpos, 24)?;
        while self.bitpos > 0 {
            if BACKWARD {
                self.p -= 1;
                // The logical cursor may be just before byte zero during
                // lookahead. Real slice offsets always fit in isize.
                if self.p.index as isize >= self.p_end.index as isize {
                    self.bits |= u32::from(source.get_byte(self.p)?) << self.bitpos;
                }
            } else {
                if self.p < self.p_end {
                    self.bits |= u32::from(source.get_byte(self.p)?) << self.bitpos;
                }
                self.p += 1;
            }
            self.bitpos -= 8;
        }
        Ok(())
    }

    /// Byte boundary after data already consumed, excluding any lookahead.
    pub(super) fn position(&self) -> Pointer<SRC> {
        let pending = (24 - self.bitpos) >> 3;
        if BACKWARD {
            self.p + pending
        } else {
            self.p - pending
        }
    }

    /// A multi-array length has an implicit leading one, then 0..=16 bits.
    pub(super) fn interval_length(&mut self, source: &Core, width: u8) -> Res<usize> {
        self.assert_le(width, 16)?;
        self.refill(source)?;
        Ok((1 << width) | self.read_bits_no_refill_zero(i32::from(width)) as usize)
    }

    pub fn read_bit(&mut self, source: &Core) -> Res<bool> {
        self.refill(source).at(self)?;
        Ok(self.read_bit_no_refill())
    }

    pub fn read_bit_no_refill(&mut self) -> bool {
        let r = self.bits >> 31;
        self.bits <<= 1;
        self.bitpos += 1;
        r != 0
    }

    /// Read |n| bits without refilling.
    pub fn read_bits_no_refill(&mut self, n: i32) -> i32 {
        let r = self.bits >> (32 - n);
        self.bits <<= n;
        self.bitpos += n;
        r as _
    }

    /// Read |n| bits without refilling, n may be zero.
    pub fn read_bits_no_refill_zero(&mut self, n: i32) -> i32 {
        let r = self.bits >> 1 >> (31 - n);
        self.bits <<= n;
        self.bitpos += n;
        r as _
    }

    /// Return a signed history offset. Scaled offsets may subsequently
    /// receive low bits from a separate stream.
    pub fn read_offset(&mut self, source: &Core, cmd: u8, scaled: bool) -> Res<i32> {
        let cmd = i32::from(cmd);
        let offset = if scaled {
            let n = cmd >> 3;
            self.assert_le(n, 26)?;
            let mut value = (8 + (cmd & 7)) << n;
            if n > 24 {
                value |= self.read_bits_no_refill(24) << (n - 24);
                self.refill(source)?;
                value |= self.read_bits_no_refill(n - 24);
            } else {
                value |= self.read_bits_no_refill_zero(n);
            }
            8 - value
        } else if cmd < 0xf0 {
            let n = (cmd >> 4) + 4;
            let high = (1 << n) | self.read_bits_no_refill(n);
            248 - (high << 4) - (cmd & 15)
        } else {
            let n = cmd - 0xf0 + 4;
            let high = (1 << n) | self.read_bits_no_refill(n);
            self.refill(source)?;
            let low = self.read_bits_no_refill(12);
            let distance = 8_322_816 + (i64::from(high) << 12) + i64::from(low);
            -i32::try_from(distance).at(self)?
        };
        self.refill(source)?;
        Ok(offset)
    }

    /// The extended-length count and the extensions themselves use
    /// the same prefix code with zero and six extra bits respectively.
    pub fn read_excess<const EXTRA: i32>(&mut self, source: &Core) -> Res<i32> {
        let zeros = self.leading_zeros();
        self.assert_le(zeros, 18 - EXTRA)?;
        self.bitpos += zeros;
        self.bits <<= zeros;
        self.refill(source)?;
        let value = self.read_bits_no_refill(zeros + 1 + EXTRA) - (1 << EXTRA);
        self.refill(source)?;
        Ok(value)
    }

    pub fn read_fluff(&mut self, num_symbols: i32) -> usize {
        if num_symbols == 256 {
            return 0;
        }

        let mut x = 257 - num_symbols;
        if x > num_symbols {
            x = num_symbols;
        }

        x *= 2;

        let y = (x - 1i32).ilog2() + 1;

        let v = self.bits >> (32 - y);
        let z = (1 << y) - x as u32;

        if (v >> 1) >= z {
            self.bits <<= y;
            self.bitpos += y as i32;
            (v - z) as _
        } else {
            self.bits <<= y - 1;
            self.bitpos += (y - 1) as i32;
            (v >> 1) as _
        }
    }

    pub fn leading_zeros(&self) -> i32 {
        self.bits.leading_zeros() as _
    }
}
