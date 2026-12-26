use super::repeat_match;
use crate::ooz::error::{ErrorContext, Res, ResultBuilder, WithContext};
use std::array;
use wide::{CmpGt, i16x8, i16x16};

type LznaBitModel = u16;

/// State for a 4-bit value RANS model
struct LznaNibbleModel {
    prob: i16x16,
}

/// State for a 3-bit value RANS model
struct Lzna3bitModel {
    prob: i16x8,
}

/// State for the literal model
#[derive(Default)]
struct LznaLiteralModel {
    upper: [LznaNibbleModel; 16],
    lower: [LznaNibbleModel; 16],
    nomatch: [LznaNibbleModel; 16],
}

/// State for a model representing a far distance
struct LznaFarDistModel {
    first_lo: LznaNibbleModel,
    first_hi: LznaNibbleModel,
    second: [LznaBitModel; 31],
    third: [[LznaBitModel; 31]; 2],
}

/// State for a model representing a near distance
struct LznaNearDistModel {
    first: LznaNibbleModel,
    second: [LznaBitModel; 16],
    third: [[LznaBitModel; 16]; 2],
}

/// State for model representing the low bits of a distance
struct LznaLowBitsDistanceModel {
    d: [LznaNibbleModel; 2],
    v: LznaBitModel,
}

/// State for model used for the short lengths for recent matches
#[derive(Default)]
struct LznaShortLengthRecentModel {
    a: [Lzna3bitModel; 4],
}

/// State for model for long lengths
#[derive(Default)]
struct LznaLongLengthModel {
    first: [LznaNibbleModel; 4],
    second: LznaNibbleModel,
    third: LznaNibbleModel,
}

/// Complete LZNA state
pub struct LznaState {
    match_history: [u32; 4],
    literal: [LznaLiteralModel; 4],
    is_literal: [LznaBitModel; 12 * 8],
    typ: [LznaNibbleModel; 12 * 8],
    short_length_recent: [LznaShortLengthRecentModel; 4],
    long_length_recent: LznaLongLengthModel,
    low_bits_of_distance: [LznaLowBitsDistanceModel; 2],
    short_length: [[LznaBitModel; 4]; 12],
    near_dist: [LznaNearDistModel; 2],
    medium_length: Lzna3bitModel,
    long_length: LznaLongLengthModel,
    far_distance: LznaFarDistModel,
}

impl Default for LznaNibbleModel {
    fn default() -> Self {
        Self {
            prob: i16x16::from([
                0x0000, 0x0800, 0x1000, 0x1800, 0x2000, 0x2800, 0x3000, 0x3800, 0x4000, 0x4800,
                0x5000, 0x5800, 0x6000, 0x6800, 0x7000, 0x7800,
            ]),
        }
    }
}

impl Default for Lzna3bitModel {
    fn default() -> Self {
        Self {
            prob: i16x8::from([
                0x0000, 0x1000, 0x2000, 0x3000, 0x4000, 0x5000, 0x6000, 0x7000,
            ]),
        }
    }
}

impl Default for LznaNearDistModel {
    fn default() -> Self {
        Self {
            first: Default::default(),
            second: [0x2000; 16],
            third: [[0x2000; 16]; 2],
        }
    }
}

impl Default for LznaLowBitsDistanceModel {
    fn default() -> Self {
        Self {
            v: 0x2000,
            d: Default::default(),
        }
    }
}

impl Default for LznaFarDistModel {
    fn default() -> Self {
        Self {
            first_lo: Default::default(),
            first_hi: Default::default(),
            second: [0x2000; 31],
            third: [[0x2000; 31]; 2],
        }
    }
}

impl LznaState {
    pub fn new() -> Self {
        Self {
            match_history: [1; 4],
            is_literal: [0x1000; 96],
            short_length: [[0x2000; 4]; 12],

            typ: array::from_fn(|_| Default::default()),
            literal: Default::default(),
            short_length_recent: Default::default(),
            long_length_recent: Default::default(),
            low_bits_of_distance: Default::default(),
            near_dist: Default::default(),
            medium_length: Default::default(),
            long_length: Default::default(),
            far_distance: Default::default(),
        }
    }

    fn remember(&mut self, distance: u32) {
        self.match_history.rotate_right(1);
        self.match_history[0] = distance;
    }

    fn promote(&mut self, slot: usize) {
        self.match_history[..=slot].rotate_right(1);
    }

    fn preprocess_match_history(&mut self) {
        if let Some(slot) = self.match_history.iter().position(|&d| d < 0xc000) {
            self.promote(slot);
        } else {
            self.remember(4);
        }
    }
}

pub struct Lzna<'a> {
    bits_a: u64,
    bits_b: u64,
    input: &'a [u8],
    output: &'a mut [u8],
    dst: usize,
}

impl<'a> ErrorContext for Lzna<'a> {}

impl<'a> Lzna<'a> {
    pub(crate) fn new(input: &'a [u8], output: &'a mut [u8], dst: usize) -> Lzna<'a> {
        Self {
            input,
            output,
            dst,
            bits_a: 0,
            bits_b: 0,
        }
    }

    /// Initialize bit reader with 2 parallel streams. Every decode operation
    /// swaps the two streams.
    fn init(&mut self) -> Res<()> {
        self.bits_a = self.init_bits()?;
        self.bits_b = self.init_bits()?;
        Ok(())
    }

    fn init_bits(&mut self) -> Res<u64> {
        let d = self.read_byte()? as i32;
        let n = d >> 4;
        self.assert_le(n, 8)?;
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 8) | self.read_byte()? as u64;
        }
        self.assert_le(v, u64::MAX >> 4)?;
        Ok((v << 4) | (d & 0xF) as u64)
    }

    fn read_byte(&mut self) -> Res<u8> {
        let (&value, rest) = self.input.split_first().msg_of(&"LZNA byte")?;
        self.input = rest;
        Ok(value)
    }

    fn read(&mut self) -> Res<u32> {
        let (bytes, rest) = self.input.split_first_chunk().msg_of(&"LZNA word")?;
        self.input = rest;
        Ok(u32::from_le_bytes(*bytes))
    }

    fn write(&mut self, v: u8) {
        self.output[self.dst] = v;
        self.dst += 1;
    }

    /// Renormalize by filling up the RANS state and swapping the two streams
    fn renormalize(&mut self) -> Res<()> {
        let mut x = self.bits_a;
        if x < 0x80000000 {
            x = (x << 32) | self.read()? as u64;
        }
        self.bits_a = self.bits_b;
        self.bits_b = x;
        Ok(())
    }

    /// Read a single bit with a uniform distribution.
    fn read_bool(&mut self) -> Res<bool> {
        let r = self.bits_a & 1;
        self.bits_a >>= 1;
        self.renormalize().at(self)?;
        Ok(r == 1)
    }

    /// Read a number of bits with a uniform distribution.
    fn read_n_bits(&mut self, bits: usize) -> Res<usize> {
        let rv = self.bits_a & ((1 << bits) - 1);
        self.bits_a >>= bits;
        self.renormalize()?;
        Ok(rv as usize)
    }

    /// Read a 4-bit value using an adaptive RANS model
    fn read_nibble(&mut self, model: &mut LznaNibbleModel) -> Res<usize> {
        let x = self.bits_a;

        let arr = model.prob.as_array_ref();
        let cmp = model.prob.cmp_gt(i16x16::splat(x as i16 & 0x7FFF));

        let bitindex = cmp.move_mask().trailing_zeros().min(16) as usize;
        let start = *arr.get(bitindex - 1).unwrap_or(&0) as u64;
        let end = arr.get(bitindex).map(|&v| v as u64).unwrap_or(0x8000);

        let mut update = cmp & i16x16::splat(0x7FD9);
        update += i16x16::from(array::from_fn(|i| i as i16 * 8));
        update -= model.prob;
        update = update >> 7;
        model.prob += update;

        self.bits_a = (end - start) * (x >> 15) + (x & 0x7FFF) - start;
        self.renormalize().at(self)?;
        Ok(bitindex - 1)
    }

    /// Read a 3-bit value using an adaptive RANS model
    fn read_3_bits(&mut self, model: &mut Lzna3bitModel) -> Res<usize> {
        let x = self.bits_a;

        let arr = model.prob.as_array_ref();
        let cmp = model.prob.cmp_gt(i16x8::splat(x as i16 & 0x7FFF));

        let bitindex = cmp.move_mask().trailing_zeros().min(8) as usize;
        let start = *arr.get(bitindex - 1).unwrap_or(&0) as u64;
        let end = arr.get(bitindex).map(|&v| v as u64).unwrap_or(0x8000);

        let mut update = cmp & i16x8::splat(0x7FE5);
        update += i16x8::from([0, 8, 16, 24, 32, 40, 48, 56]);
        update -= model.prob;
        update = update >> 7;
        model.prob += update;

        self.bits_a = (end - start) * (x >> 15) + (x & 0x7FFF) - start;
        self.renormalize().at(self)?;
        Ok(bitindex - 1)
    }

    /// Read a 1-bit value using an adaptive RANS model
    fn read_1_bit(&mut self, model: &mut LznaBitModel, nbits: i32, shift: i32) -> Res<usize> {
        self.assert_lt(nbits, 32)?;
        let magn = 1u64 << nbits;
        let q = *model as u64 * (self.bits_a >> nbits);
        if (self.bits_a & (magn - 1)) >= *model as u64 {
            self.bits_a -= q + *model as u64;
            *model = *model - (*model >> shift);
            self.renormalize().at(self)?;
            Ok(1)
        } else {
            self.bits_a = (self.bits_a & (magn - 1)) + q;
            *model += ((magn - *model as u64) >> shift) as LznaBitModel;
            self.renormalize().at(self)?;
            Ok(0)
        }
    }

    fn read_far_distance(&mut self, lut: &mut LznaState) -> Res<usize> {
        let model = &mut lut.far_distance;
        let mut n = self.read_nibble(&mut model.first_lo)?;
        if n == 15 {
            n += self.read_nibble(&mut model.first_hi)?;
        }
        self.read_distance(
            n,
            &mut model.second,
            &mut model.third,
            &mut lut.low_bits_of_distance,
        )
    }

    fn read_near_distance(&mut self, lut: &mut LznaState, idx: usize) -> Res<usize> {
        let model = &mut lut.near_dist[idx];
        let n = self.read_nibble(&mut model.first)?;
        self.read_distance(
            n,
            &mut model.second,
            &mut model.third,
            &mut lut.low_bits_of_distance,
        )
    }

    fn read_distance<const N: usize>(
        &mut self,
        n: usize,
        second: &mut [LznaBitModel; N],
        third: &mut [[LznaBitModel; N]; 2],
        low: &mut [LznaLowBitsDistanceModel; 2],
    ) -> Res<usize> {
        let mut hi = 0;
        if n != 0 {
            hi = self.read_1_bit(&mut second[n - 1], 14, 6)? + 2;
            if n >= 2 {
                hi = (hi << 1) + self.read_1_bit(&mut third[hi - 2][n - 1], 14, 6)?;
                if n > 2 {
                    hi = (hi << (n - 2)) + self.read_n_bits(n - 2)?;
                }
            }
            hi -= 1;
        }
        let model = &mut low[usize::from(hi == 0)];
        let bit = self.read_1_bit(&mut model.v, 14, 6)?;
        let nibble = self.read_nibble(&mut model.d[bit])?;
        let distance = (hi as u64 * 32) + (bit + 2 * nibble + 1) as u64;
        Ok(u32::try_from(distance).at(self)? as usize)
    }

    /// Read a length using the length model.
    fn read_length(&mut self, model: &mut LznaLongLengthModel) -> Res<usize> {
        let mut length = self.read_nibble(&mut model.first[self.dst & 3]).at(self)?;
        if length >= 12 {
            let mut b = self.read_nibble(&mut model.second).at(self)?;
            if b >= 15 {
                b = 15 + self.read_nibble(&mut model.third).at(self)?;
            }
            let mut n = 0;
            let mut base = 0;
            if b != 0 {
                n = (b - 1) >> 1;
                base = ((((b - 1) & 1) + 2) << n) - 1;
            }
            length += (self.read_n_bits(n).at(self)? + base) * 4;
        }
        Ok(length)
    }

    fn literal(&mut self, lut: &mut LznaState, predictor: u8) -> Res<u8> {
        let model = &mut lut.literal[self.dst & 3];
        let high = usize::from(predictor >> 4);
        let x = self.read_nibble(&mut model.upper[high])?;
        let low = if x == high {
            &mut model.lower[usize::from(predictor & 15)]
        } else {
            &mut model.nomatch[x]
        };
        Ok(((x << 4) + self.read_nibble(low)?) as u8)
    }

    fn match_run(&mut self, lut: &mut LznaState, state: usize, kind: usize) -> Res<(usize, usize)> {
        if kind == 0 {
            return Ok((1, if state >= 7 { 11 } else { 9 }));
        }
        if kind < 4 {
            let (distance, len) = if kind == 1 {
                let extra = self.read_1_bit(&mut lut.short_length[state][self.dst & 3], 14, 4)?;
                (self.read_near_distance(lut, extra)?, 3 + extra)
            } else {
                let len = if kind == 2 {
                    5 + self.read_3_bits(&mut lut.medium_length)?
                } else {
                    13 + self.read_length(&mut lut.long_length)?
                };
                (self.read_far_distance(lut)?, len)
            };
            lut.remember(distance as u32);
            return Ok((len, if state >= 7 { 10 } else { 7 }));
        }
        let slot = if kind >= 12 {
            kind - 12
        } else {
            (kind - 4) >> 1
        };
        lut.promote(slot);
        let len = if kind >= 12 {
            2
        } else if kind & 1 == 1 {
            11 + self.read_length(&mut lut.long_length_recent)?
        } else {
            3 + self.read_3_bits(&mut lut.short_length_recent[slot].a[self.dst & 3])?
        };
        Ok((len, if state >= 7 { 11 } else { 8 }))
    }

    pub(crate) fn decode_quantum(&mut self, lut: &mut LznaState) -> Res<usize> {
        let end = self
            .output
            .len()
            .checked_sub(8)
            .msg_of(&"LZNA final states")?;
        self.assert_le(self.dst.max(1), end)?;
        let input_len = self.input.len();
        lut.preprocess_match_history();
        self.init()?;
        let mut state = 5;
        if self.dst == 0 {
            let value = if self.read_bool()? {
                0
            } else {
                self.literal(lut, 0)?
            };
            self.write(value);
        }
        while self.dst < end {
            let index = (self.dst & 7) + 8 * state;
            if self.read_1_bit(&mut lut.is_literal[index], 13, 5)? != 0 {
                let kind = self.read_nibble(&mut lut.typ[index])?;
                let (length, next) = self.match_run(lut, state, kind)?;
                let distance = lut.match_history[0] as usize;
                repeat_match(&mut self.output[..end], self.dst, distance, length)?;
                self.dst += length;
                state = next;
            } else {
                let from = self
                    .dst
                    .checked_sub(lut.match_history[0] as usize)
                    .msg_of(&"LZNA literal history")?;
                let value = self.literal(lut, self.output[from])?;
                self.write(value);
                state = [0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 4, 5][state];
            }
        }
        self.output[end..end + 4].copy_from_slice(&(self.bits_a as u32).to_le_bytes());
        self.output[end + 4..].copy_from_slice(&(self.bits_b as u32).to_le_bytes());
        Ok(input_len - self.input.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_larger_than_the_history_slot_do_not_wrap() {
        let mut state = LznaState::new();
        let mut reader = Lzna::new(&[255; 32], &mut [], 0);
        reader.bits_a = u64::MAX;
        reader.bits_b = u64::MAX;
        assert!(reader.read_far_distance(&mut state).is_err());
    }

    #[test]
    fn preprocessing_promotes_the_first_short_distance_or_inserts_four() {
        for i in 0..=4 {
            let mut state = LznaState::new();
            let mut expected = [0xc000, 0xc001, 0xc002, 0xc003];
            if i < 4 {
                expected[i] = 37;
            }
            state.match_history = expected;
            state.preprocess_match_history();
            if i < 4 {
                expected[..=i].rotate_right(1);
            } else {
                expected = [4, 0xc000, 0xc001, 0xc002];
            }
            assert_eq!(state.match_history, expected);
        }
    }

    #[test]
    fn all_match_kinds_keep_history_and_length_selection_in_sync() {
        for previous in [6, 7] {
            for kind in 0..16 {
                let mut state = LznaState::new();
                state.match_history = [10, 11, 12, 13];
                let mut decoder = Lzna::new(&[0; 64], &mut [], 0);
                let (length, next) = decoder.match_run(&mut state, previous, kind).unwrap();
                let mut history = [10, 11, 12, 13];
                let (wanted, low, high) = match kind {
                    0 => (1, 9, 11),
                    1..=3 => {
                        history = [1, 10, 11, 12];
                        ([0, 3, 5, 13][kind], 7, 10)
                    }
                    _ => {
                        let index = if kind < 12 { (kind - 4) / 2 } else { kind - 12 };
                        history[..=index].rotate_right(1);
                        let length = if kind >= 12 {
                            2
                        } else if kind % 2 == 0 {
                            3
                        } else {
                            11
                        };
                        (length, 8, 11)
                    }
                };
                assert_eq!(state.match_history, history);
                assert_eq!(
                    (length, next),
                    (wanted, if previous == 6 { low } else { high })
                );
            }
        }
    }

    #[test]
    fn literal_quanta_resume_after_previous_history() {
        let mut state = LznaState::new();
        let mut output = [1; 48];
        for (offset, end) in [(0, 24), (24, 48)] {
            let mut decoder = Lzna::new(&[0; 256], &mut output[..end], offset);
            decoder.decode_quantum(&mut state).unwrap();
            assert_eq!(&output[offset..end], &[0; 24]);
        }
    }
}
