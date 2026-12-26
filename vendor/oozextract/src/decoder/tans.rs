//! Table-based asymmetric numeral systems. Five states alternate
//! between two little-endian bit streams that meet on a byte boundary.

use crate::decoder::Core;
use crate::decoder::bit_reader::BitReader;
use crate::decoder::pointer::Pointer;
use crate::ooz::error::{ErrorContext, Res, ResultBuilder, WithContext};

struct Payload<const SRC: u8> {
    front: Pointer<SRC>,
    back: Pointer<SRC>,
    words: [usize; 2],
    available: [u32; 2],
}

impl<const SRC: u8> Payload<SRC> {
    // Read only bytes belonging to this lane. In particular, five
    // initial states need as few as five bytes, with no padding.
    fn read(&mut self, core: &Core, lane: usize, width: u32) -> Res<usize> {
        let word = &mut self.words[lane];
        let available = &mut self.available[lane];
        while *available < width {
            core.assert_lt(self.front, self.back)?;
            let p = if lane == 0 {
                let p = self.front;
                self.front += 1;
                p
            } else {
                self.back -= 1;
                self.back
            };
            *word |= usize::from(core.get_byte(p)?) << *available;
            *available += 8;
        }
        let value = *word & ((1 << width) - 1);
        *word >>= width;
        *available -= width;
        Ok(value)
    }
}

#[derive(Default, Clone, Copy)]
struct Entry {
    symbol: u8,
    width: u8,
    base: u16,
}

impl Entry {
    fn new(symbol: u8, rank: usize, precision: u32) -> Self {
        let width = precision - rank.ilog2();
        let base = (rank << width) & ((1 << precision) - 1);
        Self {
            symbol,
            width: width as u8,
            base: base as u16,
        }
    }
}

impl Core<'_> {
    pub(super) fn decode_tans<const SRC: u8, const DST: u8>(
        &mut self,
        src: Pointer<SRC>,
        src_size: usize,
        dst: Pointer<DST>,
        dst_size: usize,
    ) -> Res<usize> {
        self.assert_le(8, src_size)?;
        self.assert_le(5, dst_size)?;
        let end = src + src_size;
        let mut bits = BitReader::<SRC>::new(self, src, end)?;
        self.assert(!bits.read_bit_no_refill(), "reserved bit")?;
        let precision = bits.read_bits_no_refill(2) as u32 + 8;
        let mut weights = [0; 256];
        if bits.read_bit_no_refill() {
            self.dense_weights(&mut bits, &mut weights)?;
        } else {
            self.sparse_weights(&mut bits, precision, &mut weights)?;
        }
        let lut = self.tans_lut(&weights, precision)?;
        let mut payload = Payload {
            front: bits.p - ((24 - bits.bitpos) / 8),
            back: end,
            words: [0; 2],
            available: [0; 2],
        };
        let mut states = [0; 5];
        for (i, state) in states.iter_mut().enumerate() {
            *state = payload.read(self, i & 1, precision)?;
        }
        for i in 0..dst_size - 5 {
            let state = &mut states[i % 5];
            let entry = lut.get(*state).msg_of(&"tANS state")?;
            self.set(dst + i, entry.symbol)?;
            *state = usize::from(entry.base)
                + payload.read(self, (i / 5) & 1, u32::from(entry.width))?;
        }
        self.assert_eq(payload.front, payload.back)?;
        for (i, state) in states.into_iter().enumerate() {
            self.set(dst + (dst_size - 5 + i), u8::try_from(state).at(self)?)?;
        }
        Ok(src_size)
    }

    fn sparse_weights<const SRC: u8>(
        &self,
        bits: &mut BitReader<SRC>,
        precision: u32,
        weights: &mut [u16; 256],
    ) -> Res<()> {
        let count = bits.read_bits_no_refill(3) + 1;
        let width = bits.read_bits_no_refill(4);
        self.assert_le(1, width)?;
        self.assert_le(width, precision as i32)?;
        let mut remaining = 1 << precision;
        let mut weight = 0;
        for i in 0..=count {
            bits.refill(self)?;
            let slot = &mut weights[bits.read_bits_no_refill(8) as usize];
            self.assert_eq(*slot, 0)?;
            if i == count {
                self.assert_le(weight.max(2), remaining)?;
                *slot = remaining as u16;
            } else {
                weight += bits.read_bits_no_refill(width);
                self.assert_le(1, weight)?;
                self.assert_lt(weight, remaining)?;
                *slot = weight as u16;
                remaining -= weight;
            }
        }
        Ok(())
    }

    fn dense_weights<const SRC: u8>(
        &mut self,
        bits: &mut BitReader<SRC>,
        weights: &mut [u16; 256],
    ) -> Res<()> {
        let q = bits.read_bits_no_refill(3);
        let count = bits.read_bits_no_refill(8) + 1;
        self.assert_le(2, count)?;
        let fluff = bits.read_fluff(count);
        let mut rice = [0; 512];
        self.read_rice_table(bits, &mut rice, count as usize, fluff, 0)?;
        let ranges = self.convert_to_ranges(count, fluff, &rice, bits)?;
        let mut codes = rice.into_iter();
        let mut average = 6;
        for range in ranges {
            let start = usize::from(range.symbol);
            for slot in &mut weights[start..start + usize::from(range.num)] {
                let extra = i32::from(codes.next().msg_of(&"rice code")?) + q;
                self.assert_le(extra, 15)?;
                bits.refill(self)?;
                let mut v = bits.read_bits_no_refill_zero(extra) + (1 << extra) - (1 << q);
                let mean = average >> 2;
                if v <= 2 * mean {
                    v = mean + ((v >> 1) ^ -(v & 1));
                }
                average += v.min(2 * mean) - mean;
                *slot = u16::try_from(v + 1).at(self)?;
            }
        }
        Ok(())
    }

    // Singletons occupy the tail. Divide the rest round-robin among
    // four consecutive lanes. Each symbol visits the lanes in order
    // and assigns successive ranks from weight through 2*weight - 1.
    fn tans_lut(&self, weights: &[u16; 256], precision: u32) -> Res<Vec<Entry>> {
        let len = 1usize << precision;
        self.assert_eq(weights.iter().copied().map(usize::from).sum::<usize>(), len)?;
        let mut table = vec![Entry::default(); len];
        let mut tail = len - weights.iter().filter(|&&n| n == 1).count();
        let mut heads: [usize; 4] = std::array::from_fn(|i| i * (tail / 4) + i.min(tail % 4));
        let mut used = 0;
        for (symbol, &weight) in weights.iter().enumerate() {
            let symbol = symbol as u8;
            let weight = usize::from(weight);
            if weight == 0 {
                continue;
            }
            if weight == 1 {
                table[tail] = Entry::new(symbol, 1, precision);
                tail += 1;
                continue;
            }
            let mut rank = weight;
            for (lane, head) in heads.iter_mut().enumerate() {
                let n = (weight + ((used + 3 - lane) & 3)) / 4;
                for entry in &mut table[*head..*head + n] {
                    *entry = Entry::new(symbol, rank, precision);
                    rank += 1;
                }
                *head += n;
            }
            used += weight;
        }
        Ok(table)
    }
}
