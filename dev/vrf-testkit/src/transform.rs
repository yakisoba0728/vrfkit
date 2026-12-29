//! Independent, encode-only replay content block transforms.
//!
//! Each block starts a fresh sequence using its exact bit length and actor
//! GUID. Headers, packet padding and other blocks never enter the transform.
#![forbid(unsafe_code)]

mod tables;
#[cfg(test)]
mod tests;

use crate::{BitBuf, count, pack, unpack};
use tables::{WIRE_8, WIRE_32, WIRE_64};

#[derive(Clone, Copy)]
enum Op {
    Add(u32),
    Sub(u32),
    Xor(u32),
    Left(u32),
    Right(u32),
    Flip,
    Reverse,
    Pairs,
    Lookup,
}
use Op::*;

// Store the operations in wire-encoding order. All widths run the same
// instructions, with their own rotation and lookup conventions.
macro_rules! profiles {
    ($($name:ident $release:literal $salt:literal [$($op:expr),+])*) => {
        /// Select an exact replay profile. The default testkit header uses V1210.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Build { $($name),* }

        impl Build {
            pub const ALL: &[Self] = &[$(Self::$name),*];

            pub const fn branch(self) -> &'static str {
                match self {
                    $(Self::$name => concat!("++Ares-Core+release-", $release)),*
                }
            }

            pub fn from_branch(branch: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|b| b.branch() == branch)
            }

            fn recipe(self) -> (u32, &'static [Op]) {
                match self {
                    $(Self::$name => ($salt, &[$($op),+])),*
                }
            }
        }
    };
}

profiles! {
    V1106 "11.06" 0x3325_e3bd [Pairs, Reverse, Lookup, Lookup, Xor(6), Lookup, Sub(8)]
    V1107 "11.07" 0x17b0_77d3 [Xor(1), Pairs, Flip, Reverse, Lookup, Xor(8)]
    V1108 "11.08" 0xacf2_cdff [Pairs, Add(2), Right(5), Right(6), Left(7), Flip]
    V1109 "11.09" 0x12cf_14e5 [Xor(1), Pairs, Right(3), Pairs, Xor(6), Xor(7), Lookup]
    V1110 "11.10" 0x34e9_d3ec [Flip, Lookup, Reverse, Add(4), Right(5), Add(6), Xor(7), Add(8)]
    V1111 "11.11" 0xc444_5c41 [Right(1), Lookup, Pairs, Right(6), Lookup, Xor(8)]
    V1200 "12.00" 0x7087_6679 [Flip, Xor(3), Xor(4), Add(5), Xor(6), Reverse, Left(8)]
    V1201 "12.01" 0x13fd_d831 [Sub(1), Xor(2), Lookup, Right(4), Pairs, Add(6), Xor(7), Lookup]
    V1202 "12.02" 0x9830_d09d [Reverse, Add(2), Reverse, Lookup, Pairs, Reverse, Left(7), Right(8)]
    V1203 "12.03" 0x33d5_9dff [Sub(1), Right(2), Lookup, Right(4), Right(5), Sub(6), Add(7), Pairs]
    V1204 "12.04" 0xa568_4b42 [Right(1), Lookup, Sub(4), Left(5), Right(6), Left(7), Left(8)]
    V1205 "12.05" 0xc21d_548c [Flip, Lookup, Left(3), Add(4), Reverse, Flip, Left(8)]
    V1206 "12.06" 0x8d68_6ca6 [Add(1), Reverse, Right(3), Reverse, Add(6), Left(7), Xor(8)]
    V1207 "12.07" 0x2d21_d7c3 [Add(3), Lookup, Pairs, Xor(6), Sub(7), Xor(8)]
    V1208 "12.08" 0xce2e_33e5 [Left(1), Sub(2), Reverse, Xor(4), Lookup, Right(7)]
    V1209 "12.09" 0x7ff2_feec [Right(1), Right(2), Xor(3), Flip, Right(5), Right(6), Xor(7), Right(8)]
    V1210 "12.10" 0x12fd_0ee5 [Pairs, Xor(4), Left(5), Add(6), Pairs, Left(8)]
    V1211 "12.11" 0x409d_36a3 [Pairs, Add(2), Add(3), Add(4), Reverse, Sub(6), Pairs, Left(8)]
    V1300 "13.00" 0x2949_b6ef [Left(1), Lookup, Xor(3), Flip, Sub(6), Reverse, Sub(8)]
    V1301 "13.01" 0xe62f_cd5c [Sub(1), Flip, Left(4), Xor(5), Pairs, Flip]
    V1302 "13.02" 0x9e81_a37c [Left(2), Right(3), Reverse, Flip, Add(6), Reverse, Lookup]
    V1304 "13.04" 0x076d_c658 [Right(1), Sub(2), Sub(3), Pairs, Add(5), Xor(6), Left(7)]
    V1305 "13.05" 0x48c2_6613 [Right(1), Right(2), Xor(3), Xor(4), Add(5), Right(6), Add(7), Xor(8)]
    V1306 "13.06" 0xe974_593c [Lookup, Sub(2), Flip, Lookup, Reverse, Pairs, Xor(7), Pairs]
    V1308 "13.08" 0x3c17_a9fa [Reverse, Lookup, Lookup, Left(4), Lookup, Right(6), Reverse, Sub(8)]
    V1309 "13.09" 0x7e8c_b50f [Reverse, Lookup, Add(3), Pairs, Add(5), Lookup, Sub(7), Sub(8)]
    V1310 "13.10" 0x2c24_9eb3 [Add(1), Flip, Xor(3), Pairs, Right(6), Flip, Add(8)]
    V1311 "13.11" 0x1a9c_e28d [Pairs, Right(3), Add(4), Right(5), Right(6), Pairs]
    VChina1311 "china-13.11" 0x801d_636c [Pairs, Xor(2), Add(3), Lookup, Sub(5), Right(6), Add(7), Xor(8)]
}

impl Build {
    /// Encode an exact logical window and preserve its length.
    pub fn encode(self, actor: u32, plain: &[bool]) -> BitBuf {
        let mut buf = pack(plain);
        self.scramble(actor, &mut buf, plain.len());
        let mut bits = unpack(&buf);
        bits.truncate(plain.len());
        bits
    }

    /// Transform the first bit_count bits in place. Spare bytes and unused
    /// high bits in the final byte are untouched.
    pub fn scramble(self, actor: u32, bytes: &mut [u8], bit_count: usize) {
        assert!(bit_count.div_ceil(8) <= bytes.len());
        let (salt, program) = self.recipe();
        let mut state = actor ^ count(bit_count);
        let mut a = lane(state.wrapping_add(salt));
        let mut b = lane(state);
        let (mut whole, tail) = bytes.split_at_mut(bit_count / 8);
        while !whole.is_empty() {
            let len = match whole.len() {
                8.. => 8,
                4.. => 4,
                _ => 1,
            };
            let (word, rest) = whole.split_at_mut(len);
            encode_word(word, state, program);
            whole = rest;
            state = (a.wrapping_add(b) >> 32) as u32;
            let mix = a ^ b;
            a = a.rotate_left(55) ^ mix ^ (mix << 14);
            b = mix.rotate_left(36);
        }
        let remainder = bit_count % 8;
        if remainder > 0 {
            tail[0] ^= (state ^ salt) as u8 & ((1 << remainder) - 1);
        }
    }
}

// Only the low seven bits survive the left shift. For every profile the
// offset in that term equals the low seven bits of its salt.
fn lane(seed: u32) -> u64 {
    let mixed = seed ^ (seed >> 12) ^ (seed >> 27) ^ (seed << 25);
    u64::from(mixed).wrapping_mul(0x2545_f491_4f6c_dd1d)
}

fn encode_word(bytes: &mut [u8], state: u32, program: &[Op]) {
    let width = count(bytes.len()) * 8;
    let mask = u64::MAX >> (64 - width);
    let operand = |step| match width {
        64 => state.rotate_right(step),
        32 => state.rotate_left(step),
        _ => state.wrapping_mul(11u32.pow(step)),
    };
    let shift = |step| 1 + operand(step) % (width - 1);
    let mut input = [0; 8];
    input[..bytes.len()].copy_from_slice(bytes);
    let mut word = u64::from_le_bytes(input);
    for &op in program {
        let x = word;
        word = match op {
            Add(k) => x.wrapping_add(operand(k).into()),
            Sub(k) => x.wrapping_sub(operand(k).into()),
            Xor(k) => x ^ u64::from(operand(k)) ^ if width == 64 { u64::MAX } else { 0 },
            Left(k) => (x << shift(k)) | (x >> (width - shift(k))),
            Right(k) => (x >> shift(k)) | (x << (width - shift(k))),
            Flip => !x,
            Pairs => ((x & 0x5555_5555_5555_5555) << 1) | ((x & 0xaaaa_aaaa_aaaa_aaaa) >> 1),
            // The wide permutation reverses bits but keeps the two
            // 16-bit lanes in each reversed 32-bit half out of order.
            Reverse if width == 64 => {
                let r = x.reverse_bits();
                ((r & 0xffff_0000_ffff_0000) >> 16) | ((r & 0x0000_ffff_0000_ffff) << 16)
            }
            Reverse => x.reverse_bits() >> (64 - width),
            Lookup => {
                let table = match width {
                    64 => &WIRE_64,
                    32 => &WIRE_32,
                    _ => &WIRE_8,
                };
                u64::from_le_bytes(x.to_le_bytes().map(|b| table[usize::from(b)]))
            }
        } & mask;
    }
    bytes.copy_from_slice(&word.to_le_bytes()[..bytes.len()]);
}
