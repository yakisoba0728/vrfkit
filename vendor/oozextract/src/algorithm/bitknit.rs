use super::repeat_match;
use crate::ooz::error::{ErrorBuilder, ErrorContext, Res, ResultBuilder, WithContext};

#[derive(Copy, Clone)]
struct Base<const F: usize, const A: usize, const L: usize> {
    a: [u16; A],
    freq: [u16; F],
    adapt_interval: u16,
    lookup: [u16; L],
}

impl<const F: usize, const A: usize, const L: usize> ErrorContext for Base<F, A, L> {
    #[cfg(feature = "verbose_errors")]
    fn describe(&self) -> Option<String> {
        Some(
            match F {
                300 => "Literal",
                40 => "DistanceLsb",
                21 => "DistanceBits",
                _ => unreachable!(),
            }
            .into(),
        )
    }
}

type Literal = Base<300, 301, 512>;

type DistanceLsb = Base<40, 41, 64>;

type DistanceBits = Base<21, 22, 64>;

impl<const F: usize, const A: usize, const L: usize> Base<F, A, L> {
    const SHIFT: u16 = if A == 301 { 6 } else { 9 };
    const F_INC: u16 = 1026 - A as u16;

    fn fill_lut(&mut self) -> Res<()> {
        let mut p = 0;
        for (v, i) in self.a[1..].iter().zip(0u16..) {
            let p_end = (((v - 1) >> Self::SHIFT) + 1) as usize;
            self.lookup
                .get_mut(p..p_end)
                .message(|_| format!("{}..{} can't index [{}]", p, p_end, L))?
                .fill(i);
            p = p_end;
        }
        Ok(())
    }

    fn adapt(&mut self, sym: usize) -> Res<()> {
        self.adapt_interval = 1024;
        self.assert_lt(sym, F)?;
        if let Some(v) = self.freq.get_mut(sym) {
            *v += Self::F_INC
        } else {
            self.raise(format!("[_; {}][{}]", F, sym))?;
        }

        let mut sum = 0;
        for (f, a) in self.freq.iter_mut().zip(self.a[1..].iter_mut()) {
            sum += *f as u32;
            *a = (*a as u32).wrapping_add(sum.wrapping_sub(*a as u32) >> 1) as u16;
        }
        self.freq.fill(1);

        self.fill_lut().at(self)?;
        Ok(())
    }

    fn lookup(&mut self, bits: &mut u32) -> Res<usize> {
        let masked = (*bits & 0x7FFF) as u16;
        let i = (masked >> Self::SHIFT) as usize;
        let mut sym = *self.lookup.get(i).err()? as usize;
        if masked > *self.a.get(sym + 1).err()? {
            sym += 1;
            self.assert_lt(sym + 1, A)?;
        }
        sym += self.a[sym + 1..].iter().position(|&v| v > masked).err()?;
        let s = *self.a.get(sym).err()? as u32;
        let s1 = *self.a.get(sym + 1).err()? as u32;
        *bits = masked as u32 + (*bits >> 15) * (s1 - s) - s;
        *self.freq.get_mut(sym).err()? += 31;
        self.adapt_interval -= 1;
        if self.adapt_interval == 0 {
            self.adapt(sym).at(self)?;
        }
        Ok(sym)
    }
}

impl<const F: usize, const A: usize, const L: usize> Default for Base<F, A, L> {
    fn default() -> Self {
        let a = if Self::SHIFT == 6 {
            core::array::from_fn(|i| {
                if i < 264 {
                    ((0x8000 - 300 + 264) * i / 264) as u16
                } else {
                    ((0x8000 - 300) + i) as u16
                }
            })
        } else {
            core::array::from_fn(|i| (0x8000 * i / F) as u16)
        };

        let mut s = Self {
            a,
            freq: [1; F],
            adapt_interval: 1024,
            lookup: [0; L],
        };

        s.fill_lut().expect("initializer should not fail");
        s
    }
}

pub(crate) struct BitknitState {
    recent_dist: [u32; 8],
    last_match_dist: u32,
    recent_dist_mask: u32,

    literals: [Literal; 4],
    distance_lsb: [DistanceLsb; 4],
    distance_bits: DistanceBits,
}

impl BitknitState {
    pub(crate) fn new() -> Self {
        Self {
            last_match_dist: 1,
            recent_dist: [1; 8],
            recent_dist_mask: (1 << 3)
                | (2 << (2 * 3))
                | (3 << (3 * 3))
                | (4 << (4 * 3))
                | (5 << (5 * 3))
                | (6 << (6 * 3))
                | (7 << (7 * 3)),
            literals: Default::default(),
            distance_lsb: Default::default(),
            distance_bits: Default::default(),
        }
    }
}

pub(crate) struct Bitknit<'a> {
    state: &'a mut BitknitState,
    input: &'a [u8],
    output: &'a mut [u8],
    src: usize,
    dst: usize,
    bits: u32,
    bits2: u32,
}

impl ErrorContext for Bitknit<'_> {}

impl<'a> Bitknit<'a> {
    pub(crate) fn new(
        input: &'a [u8],
        output: &'a mut [u8],
        state: &'a mut BitknitState,
        dst: usize,
    ) -> Bitknit<'a> {
        Self {
            state,
            input,
            output,
            src: 0,
            dst,
            bits: 0x10000,
            bits2: 0x10000,
        }
    }

    fn read<const N: usize>(&self) -> Result<&[u8; N], ErrorBuilder> {
        self.input
            .get(self.src..)
            .and_then(|s| s.first_chunk())
            .message(|_| {
                format!(
                    "Can't read {} bytes from [{}] at {}",
                    N,
                    self.input.len(),
                    self.src
                )
            })
    }

    fn read_2(&mut self) -> Res<u32> {
        let v = u16::from_le_bytes(*self.read()?);
        self.src += 2;
        Ok(v as u32)
    }

    fn read_4(&mut self) -> Res<u32> {
        let v = u32::from_le_bytes(*self.read()?);
        self.src += 4;
        Ok(v)
    }

    fn write_1(&mut self, byte: u8) -> Res<()> {
        *self.output.get_mut(self.dst).msg_of(&"literal position")? = byte;
        self.dst += 1;
        Ok(())
    }

    fn write_sym(&mut self, sym: u8) -> Res<()> {
        let distance = self.state.last_match_dist as usize;
        let at = self
            .dst
            .checked_sub(distance)
            .filter(|_| distance != 0)
            .msg_of(&"literal history")?;
        let predictor = *self.output.get(at).msg_of(&"literal offset")?;
        self.write_1(sym.wrapping_add(predictor))
    }

    fn lookup_literal(&mut self) -> Res<usize> {
        self.state.literals[self.dst & 3].lookup(&mut self.bits)
    }

    fn lookup_lsb(&mut self) -> Res<usize> {
        self.state.distance_lsb[self.dst & 3].lookup(&mut self.bits)
    }

    fn lookup_bits(&mut self) -> Res<usize> {
        self.state.distance_bits.lookup(&mut self.bits)
    }

    fn renormalize(&mut self) -> Res<()> {
        if self.bits < 0x10000 {
            self.bits = (self.bits << 16) | self.read_2().at(self)?;
        }
        std::mem::swap(&mut self.bits, &mut self.bits2);
        Ok(())
    }

    pub(crate) fn decode(&mut self) -> Res<usize> {
        let end = self
            .output
            .len()
            .checked_sub(4)
            .msg_of(&"Bitknit final states")?;
        self.assert_le(self.dst.max(1), end)?;
        let mut recent_mask = self.state.recent_dist_mask as usize;

        let v = self.read_4().at(self)?;
        if v < 0x10000 {
            return Ok(0);
        }

        let mut a = v >> 4;
        let n = v & 0xF;
        if a < 0x10000 {
            a = (a << 16) | self.read_2().at(self)?;
        }
        self.bits = a >> n;
        if self.bits < 0x10000 {
            self.bits = (self.bits << 16) | self.read_2().at(self)?;
        }
        a = (a << 16) | self.read_2().at(self)?;

        self.bits2 = (1 << (n + 16)) | (a & ((1 << (n + 16)) - 1));

        if self.dst == 0 {
            self.write_1(self.bits as u8).at(self)?;
            self.bits >>= 8;
            self.renormalize().at(self)?;
        }

        while self.dst < end {
            let mut sym = self.lookup_literal().at(self)?;
            self.renormalize().at(self)?;

            if sym < 256 {
                self.write_sym(sym as u8).at(self)?;

                if self.dst >= end {
                    break;
                }

                sym = self.lookup_literal().at(self)?;
                self.renormalize().at(self)?;

                if sym < 256 {
                    self.write_sym(sym as u8).at(self)?;
                    continue;
                }
            }

            if sym >= 288 {
                let nb = sym - 287;
                sym = (self.bits as usize & ((1 << nb) - 1)) + (1 << nb) + 286;
                self.bits >>= nb;
                self.renormalize().at(self)?;
            }

            let copy_length = sym - 254;

            sym = self.lookup_lsb().at(self)?;
            self.renormalize().at(self)?;

            let mut match_dist;
            if sym >= 8 {
                let nb = self.lookup_bits().at(self)?;
                self.renormalize().at(self)?;

                match_dist = self.bits & ((1 << (nb & 0xF)) - 1);
                self.bits >>= nb & 0xF;
                self.renormalize().at(self)?;
                if nb >= 0x10 {
                    match_dist = (match_dist << 16) | self.read_2().at(self)?;
                }
                match_dist = (32 << nb) + (match_dist << 5) + sym as u32 - 39;

                let i1 = (recent_mask >> 21) & 7;
                let i2 = (recent_mask >> 18) & 7;
                self.assert_lt(i1, self.state.recent_dist.len())?;
                self.assert_lt(i2, self.state.recent_dist.len())?;
                #[allow(clippy::indexing_slicing)]
                {
                    self.state.recent_dist[i1] = self.state.recent_dist[i2];
                    self.state.recent_dist[i2] = match_dist;
                }
            } else {
                let idx = (recent_mask >> (3 * sym)) & 7;
                let mask = !7 << (3 * sym);
                match_dist = self.state.recent_dist[idx];
                recent_mask = (recent_mask & mask) | ((idx + 8 * recent_mask) & !mask);
            }

            repeat_match(
                &mut self.output[..end],
                self.dst,
                match_dist as usize,
                copy_length,
            )?;
            self.dst += copy_length;
            self.state.last_match_dist = match_dist;
        }
        self.output[end..end + 2].copy_from_slice(&(self.bits as u16).to_le_bytes());
        self.output[end + 2..].copy_from_slice(&(self.bits2 as u16).to_le_bytes());

        self.state.recent_dist_mask = recent_mask as u32;
        Ok(self.src)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_literal_predictor_must_refer_to_emitted_history() {
        let mut state = BitknitState::new();
        state.last_match_dist = 2;
        let mut output = [4; 5];
        let mut decoder = Bitknit::new(&[], &mut output, &mut state, 1);
        assert!(decoder.write_sym(1).is_err());
        assert_eq!(output, [4; 5]);
    }
}
