use crate::decoder::Core;
use crate::decoder::pointer::Pointer;
use crate::ooz::error::{ErrorContext, Res, ResultBuilder};
use wide::{u8x16, u64x2};

pub const BASE_PREFIX: [usize; 12] = [
    0x0, 0x0, 0x2, 0x6, 0xE, 0x1E, 0x3E, 0x7E, 0xFE, 0x1FE, 0x2FE, 0x3FE,
];

impl Core<'_> {
    // Two lanes read forward from the segment start and its split.
    // The third reads backward from the segment end. All must use
    // exactly the bytes up to the split or their meeting point.
    pub(super) fn huff_segment<const SRC: u8, const DST: u8>(
        &mut self,
        mut src: Pointer<SRC>,
        mut src_end: Pointer<SRC>,
        mut dst: Pointer<DST>,
        size: usize,
        lut: &HuffRevLut,
    ) -> Res<()> {
        self.assert_le(3, src_end - src)?;
        let split = self.get_le_bytes(src, 2)?;
        src += 2;
        let mid = src + split;
        self.assert_le(mid, src_end)?;
        let mut src_mid = mid;
        let mut dst_end = dst + size;
        let (mut src_bits, mut src_bitpos) = (0, 0);
        let (mut src_mid_bits, mut src_mid_bitpos) = (0, 0);
        let (mut src_end_bits, mut src_end_bitpos) = (0, 0);

        if (src_end - src_mid) >= 4 && (dst_end - dst) >= 6 {
            dst_end -= 5;
            src_end -= 4;

            while dst < dst_end && src <= src_mid && src_mid <= src_end {
                src_bits |= (self.get_le_bytes(src, 4)? as u32) << src_bitpos;
                src += (31 - src_bitpos) >> 3;

                src_end_bits |= (self.get_be_bytes(src_end, 4)? as u32) << src_end_bitpos;
                src_end -= (31 - src_end_bitpos) >> 3;

                src_mid_bits |= (self.get_le_bytes(src_mid, 4)? as u32) << src_mid_bitpos;
                src_mid += (31 - src_mid_bitpos) >> 3;

                src_bitpos |= 0x18;
                src_end_bitpos |= 0x18;
                src_mid_bitpos |= 0x18;

                let tmp = [
                    lut.pop(&mut src_bits, &mut src_bitpos),
                    lut.pop(&mut src_end_bits, &mut src_end_bitpos),
                    lut.pop(&mut src_mid_bits, &mut src_mid_bitpos),
                    lut.pop(&mut src_bits, &mut src_bitpos),
                    lut.pop(&mut src_end_bits, &mut src_end_bitpos),
                    lut.pop(&mut src_mid_bits, &mut src_mid_bitpos),
                ];
                self.set_bytes(dst, &tmp)?;
                dst += 6;
            }
            dst_end += 5;

            src -= src_bitpos >> 3;
            src_bitpos &= 7;

            src_end += 4 + (src_end_bitpos >> 3);
            src_end_bitpos &= 7;

            src_mid -= src_mid_bitpos >> 3;
            src_mid_bitpos &= 7;
        }
        self.assert_le(src, mid)?;
        self.assert_le(src_mid, src_end)?;
        while dst < dst_end {
            let n = (mid - src).min(2);
            src_bits |= (self.get_le_bytes(src, n)? as u32) << src_bitpos;
            self.set(dst, lut.pop(&mut src_bits, &mut src_bitpos))?;
            dst += 1;
            src += (7 - src_bitpos) >> 3;
            src_bitpos &= 7;
            self.assert_le(src, mid)?;

            if dst < dst_end {
                let n = (src_end - src_mid).min(2);
                src_end_bits |= (self.get_be_bytes(src_end - n, n)? as u32) << src_end_bitpos;
                src_mid_bits |= (self.get_le_bytes(src_mid, n)? as u32) << src_mid_bitpos;
                self.set(dst, lut.pop(&mut src_end_bits, &mut src_end_bitpos))?;
                dst += 1;
                src_end -= (7 - src_end_bitpos) >> 3;
                src_end_bitpos &= 7;
                if dst < dst_end {
                    self.set(dst, lut.pop(&mut src_mid_bits, &mut src_mid_bitpos))?;
                    dst += 1;
                    src_mid += (7 - src_mid_bitpos) >> 3;
                    src_mid_bitpos &= 7;
                }
                self.assert_le(src_mid, src_end)?;
            }
        }
        self.assert_eq(src, mid)?;
        self.assert_eq(src_end, src_mid)?;
        Ok(())
    }
}

pub struct HuffRange {
    pub symbol: u16,
    pub num: u16,
}

pub struct HuffRevLut {
    // Mapping that maps a bit pattern to a code length.
    pub bits2len: [u8; 2048],
    // Mapping that maps a bit pattern to a symbol.
    pub bits2sym: [u8; 2048],
}

impl HuffRevLut {
    #[inline]
    fn pop(&self, bits: &mut u32, available: &mut i32) -> u8 {
        let slot = (*bits & 0x7ff) as usize;
        let len = self.bits2len[slot];
        *bits >>= len;
        *available -= i32::from(len);
        self.bits2sym[slot]
    }
}

impl Core<'_> {
    pub fn make_lut(&mut self, prefix_cur: &[usize; 12], syms: &[u8; 1280]) -> Res<HuffRevLut> {
        let mut len_lut = [0; 258];
        let mut sym_lut = [0; 258];
        let bits2len = bytemuck::cast_slice_mut(&mut len_lut);
        let bits2sym = bytemuck::cast_slice_mut(&mut sym_lut);
        let mut currslot = 0;
        for width in 1..=11 {
            let symbols = syms
                .get(BASE_PREFIX[width]..prefix_cur[width])
                .msg_of(&"code range")?;
            let repeat = 1 << (11 - width);
            let end = currslot + symbols.len() * repeat;
            self.assert_le(end, 2048)?;
            bits2len[currslot..end].fill(width as u8);
            let slots = &mut bits2sym[currslot..end];
            if repeat == 1 {
                slots.copy_from_slice(symbols);
            } else {
                for (chunk, &symbol) in slots.chunks_exact_mut(repeat).zip(symbols) {
                    chunk.fill(symbol);
                }
            }
            currslot = end;
        }
        self.assert_eq(currslot, 2048)?;
        Ok(HuffRevLut {
            bits2len: reverse_lut(&len_lut),
            bits2sym: reverse_lut(&sym_lut),
        })
    }
}

const OFFSETS: [usize; 32] = [
    0x00, 0x80, 0x40, 0xC0, 0x20, 0xA0, 0x60, 0xE0, 0x10, 0x90, 0x50, 0xD0, 0x30, 0xB0, 0x70, 0xF0,
    0x08, 0x88, 0x48, 0xC8, 0x28, 0xA8, 0x68, 0xE8, 0x18, 0x98, 0x58, 0xD8, 0x38, 0xB8, 0x78, 0xF8,
];

#[allow(clippy::indexing_slicing, clippy::missing_asserts_for_indexing)]
fn reverse_lut(input: &[u64; 258]) -> [u8; 2048] {
    let mut result = [0; 256];
    let mut output = &mut result[..];
    for offset in OFFSETS {
        let i = &input[offset / 8..];
        let t: [u8x16; 8] = std::array::from_fn(|j| bytemuck::cast(u64x2::splat(i[j * 32])));
        let mut iter = t.chunks_exact(2).map(|c| u8x16::unpack_low(c[0], c[1]));
        let t: [_; 4] = std::array::from_fn(|_| iter.next().unwrap_or_default());
        let mut iter = t.chunks_exact(2).map(|c| {
            [
                u8x16::unpack_low(c[0], c[1]),
                u8x16::unpack_high(c[0], c[1]),
            ]
        });
        let t: [_; 2] = std::array::from_fn(|_| iter.next().unwrap_or_default());
        let t = t
            .chunks_exact(2)
            .map(|c| {
                [
                    u8x16::unpack_low(c[0][0], c[1][0]),
                    u8x16::unpack_low(c[0][1], c[1][1]),
                    u8x16::unpack_high(c[0][0], c[1][0]),
                    u8x16::unpack_high(c[0][1], c[1][1]),
                ]
                .map(bytemuck::cast::<_, u64x2>)
            })
            .next()
            .unwrap_or_default();
        output[0] = t[0].as_array_ref()[0];
        output[128] = t[0].as_array_ref()[1];
        output[32] = t[1].as_array_ref()[0];
        output[160] = t[1].as_array_ref()[1];
        output[64] = t[2].as_array_ref()[0];
        output[192] = t[2].as_array_ref()[1];
        output[96] = t[3].as_array_ref()[0];
        output[224] = t[3].as_array_ref()[1];
        output = &mut output[1..];
    }
    bytemuck::cast(result)
}

#[test]
fn portable_lookup_reverses_each_eleven_bit_code() {
    let words: [u64; 258] = std::array::from_fn(|i| (i as u64).wrapping_mul(0x1234_5678_9abc_def1));
    let bytes: &[u8] = bytemuck::cast_slice(&words);
    let expected: [u8; 2048] =
        std::array::from_fn(|i| bytes[usize::from((i as u16).reverse_bits() >> 5)]);
    assert_eq!(reverse_lut(&words), expected);
}
