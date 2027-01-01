#![forbid(unsafe_code)]

//! Replay block transforms. One exact build selects a specialized word
//! loop. The length and actor come from the surrounding plaintext headers.

mod tables;

use std::fmt;
use vrf_base::{Cause, Cursor, Fault};
use vrf_data::{BUILDS, BuildId};

#[must_use]
pub const fn seed_for(bit_count: usize, actor_net_guid: u32) -> u32 {
    actor_net_guid ^ bit_count as u32
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsupportedBranch {
    pub branch: String,
}

impl fmt::Display for UnsupportedBranch {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "no payload transform is registered for replay branch '{}'; known branches: {}",
            self.branch,
            Transform::BRANCHES.join(", ")
        )
    }
}

impl std::error::Error for UnsupportedBranch {}

impl From<UnsupportedBranch> for Fault {
    fn from(error: UnsupportedBranch) -> Self {
        #[derive(Debug, thiserror::Error)]
        #[error("unsupported replay branch: {0}")]
        struct BranchError(#[source] UnsupportedBranch);

        Self::UnsupportedBranch(Cause::new(BranchError(error)))
    }
}

/// A validated payload profile and its measured decoding column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Transform {
    build: BuildId,
    profile: u8,
}

impl Transform {
    /// Select the canonical transform for a measured column. For replay
    /// headers use [Self::from_branch] to retain regional payload semantics.
    #[must_use]
    pub const fn from_build(build: BuildId) -> Self {
        Self {
            build,
            profile: build.index() as u8,
        }
    }

    #[must_use]
    pub fn from_branch(branch: &str) -> Option<Self> {
        let build = BuildId::for_branch(branch)?;
        if build.branch() == branch {
            return Some(Self::from_build(build));
        }
        let extra = Self::BRANCHES[BUILDS.len()..]
            .iter()
            .position(|&b| b == branch)?;
        Some(Self {
            build,
            profile: (BUILDS.len() + extra) as u8,
        })
    }

    pub fn require(branch: &str) -> Result<Self, UnsupportedBranch> {
        Self::from_branch(branch).ok_or_else(|| UnsupportedBranch {
            branch: branch.to_owned(),
        })
    }

    /// The measured catalog column, which may be shared by several branches.
    #[must_use]
    pub const fn build(self) -> BuildId {
        self.build
    }

    #[must_use]
    pub const fn branch(self) -> &'static str {
        Self::BRANCHES[self.profile as usize]
    }

    #[must_use]
    pub const fn output_byte_count(bits: usize) -> usize {
        bits.div_ceil(8)
    }

    /// Transform an already packed window. Padding and spare bytes survive.
    pub fn apply(self, buffer: &mut [u8], bits: usize, seed: u32) -> Result<(), Fault> {
        let bytes = Self::output_byte_count(bits);
        let available = (buffer.len() as u64).saturating_mul(8);
        let window = buffer.get_mut(..bytes).ok_or(Fault::InvalidBitLength {
            requested: bits as u64,
            available,
        })?;
        RUN[self.profile as usize](window, bits, seed);
        Ok(())
    }

    /// Take and transform a window. A short input or destination leaves
    /// both the cursor and destination untouched. Partial bytes are padded
    /// with zeros regardless of the scratch buffer's previous contents.
    #[inline]
    pub fn decode_from(
        self,
        input: &mut Cursor<'_>,
        bits: usize,
        seed: u32,
        output: &mut [u8],
    ) -> Result<(), Fault> {
        input.copy_bits_to(output, bits as u64)?;
        RUN[self.profile as usize](&mut output[..Self::output_byte_count(bits)], bits, seed);
        Ok(())
    }
}

// Each complete word, of any width, consumes one state. Only the low seven
// bits of the historical signed seed offset survive the 25-bit shift. Those
// bits match the build addend on every registered release.
struct State {
    key: u32,
    a: u64,
    b: u64,
}

impl State {
    #[inline]
    fn new(seed: u32, addend: u32) -> Self {
        let lane = |x: u32| {
            let bits = (x ^ (x >> 12)) ^ ((x >> 27) ^ (x << 25));
            u64::from(bits).wrapping_mul(0x2545_f491_4f6c_dd1d)
        };
        Self {
            key: seed,
            a: lane(seed.wrapping_add(addend)),
            b: lane(seed),
        }
    }

    #[inline]
    fn take(&mut self) -> u32 {
        let next = self.a.wrapping_add(self.b) >> 32;
        let diff = self.a ^ self.b;
        self.a = diff ^ (diff << 14) ^ self.a.rotate_right(9);
        self.b = diff.rotate_left(36);
        std::mem::replace(&mut self.key, next as u32)
    }
}

#[inline(always)]
fn run(
    buffer: &mut [u8],
    bits: usize,
    seed: u32,
    addend: u32,
    wide: impl Fn(u64, u32) -> u64,
    word: impl Fn(u32, u32) -> u32,
    byte: impl Fn(u8, u32) -> u8,
) {
    let mut state = State::new(seed, addend);
    let (all, tail) = buffer.split_at_mut(bits / 8);
    let mut chunks = all.chunks_exact_mut(8);
    for wide_bytes in chunks.by_ref() {
        let chunk: &mut [u8; 8] = wide_bytes.try_into().expect("full word");
        *chunk = wide(u64::from_le_bytes(*chunk), state.take()).to_le_bytes();
    }
    let remaining = chunks.into_remainder();
    let rest = if let Some((chunk, after)) = remaining.split_first_chunk_mut::<4>() {
        *chunk = word(u32::from_le_bytes(*chunk), state.take()).to_le_bytes();
        after
    } else {
        remaining
    };
    for b in rest {
        *b = byte(*b, state.take());
    }
    if let [last] = tail {
        *last ^= ((state.key ^ addend) as u8) & ((1 << (bits & 7)) - 1);
    }
}

// The profile expressions below operate at native width. Keeping the key
// alongside the word lets each table entry read in wire order. No profile
// interpreter or per-word dynamic dispatch is needed.
struct Word<T>(T, u32);

// Rotates only use the low log2(width) bits of the count. For d = width - 1
// this makes 1 + x % d equivalent to 1 + x + x / d. Choose the first shift
// above 32 for which d divides 2^shift - 1. With m = (2^shift - 1) / d,
// (x + 1) * m = (x / d) * 2^shift + (x % d + 1) * m - x / d.
// The last two terms together lie in [0, 2^shift) since x / d < m.
#[inline(always)]
fn rotation(x: u32, width: u32) -> u32 {
    let shift = match width {
        64 => 36,
        32 => 35,
        8 => 33,
        _ => unreachable!(),
    };
    // Fold x + 1 into the same multiply. Only bits [shift, shift +
    // log2(width)) of the product matter, so any overflow is discarded.
    let m = ((1u64 << shift) - 1) / u64::from(width - 1);
    let product = (u64::from(x) + 1).wrapping_mul(m + (1u64 << shift));
    (product >> shift) as u32 & (width - 1)
}

#[test]
fn rotation_counts_match_modulo_at_word_and_divisor_boundaries() {
    for width in [8, 32, 64] {
        let d = width - 1;
        let check = |x| assert_eq!(rotation(x, width), 1 + x % d);
        for bit in 0..32 {
            let value = 1u32 << bit;
            for base in [value, value - value % d, value.wrapping_mul(d)] {
                for offset in 0..=d {
                    check(base.wrapping_add(offset));
                    check(base.wrapping_sub(offset));
                }
            }
        }
        for x in 0..=u16::MAX {
            check(u32::from(x));
            check(u32::MAX - u32::from(x));
            check(u32::from(x).wrapping_mul(0x9e37_79b9));
        }
    }
}

macro_rules! width {
    ($ty:ty, $table:ident, $key:expr, $reverse:expr, $order:expr) => {
        impl Word<$ty> {
            #[inline(always)]
            fn operand(&self, stage: u32) -> u32 {
                ($key)(self.1, stage)
            }
            #[inline(always)]
            fn add(self, k: u32) -> Self {
                Self(self.0.wrapping_add(self.operand(k) as $ty), self.1)
            }
            #[inline(always)]
            fn sub(self, k: u32) -> Self {
                Self(self.0.wrapping_sub(self.operand(k) as $ty), self.1)
            }
            #[inline(always)]
            fn xor(self, k: u32) -> Self {
                let op = self.operand(k) as $ty;
                Self(self.0 ^ if <$ty>::BITS == 64 { !op } else { op }, self.1)
            }
            #[inline(always)]
            fn xorc(self, k: u32) -> Self {
                // China 13.04 complements the short operands only.
                self.xor(k).flip()
            }
            #[inline(always)]
            fn left(self, k: u32) -> Self {
                Self(
                    self.0.rotate_left(rotation(self.operand(k), <$ty>::BITS)),
                    self.1,
                )
            }
            #[inline(always)]
            fn right(self, k: u32) -> Self {
                Self(
                    self.0.rotate_right(rotation(self.operand(k), <$ty>::BITS)),
                    self.1,
                )
            }
            #[inline(always)]
            fn flip(self) -> Self {
                Self(!self.0, self.1)
            }
            #[inline(always)]
            fn rev(self) -> Self {
                Self(($reverse)(self.0), self.1)
            }
            #[inline(always)]
            fn pairs(self) -> Self {
                let even = <$ty>::MAX / 3;
                Self(((self.0 & even) << 1) | ((self.0 & !even) >> 1), self.1)
            }
            #[inline(always)]
            fn lookup(self, table: &'static tables::Table) -> Self {
                let bytes = self.0.to_le_bytes();
                let bytes = if table.permute {
                    ($order)(bytes)
                } else {
                    bytes
                };
                Self(table.$table(bytes), self.1)
            }
        }
    };
}

width!(
    u8,
    byte,
    |x: u32, k| x.wrapping_mul(11u32.pow(k)),
    u8::reverse_bits,
    |b| b
);
width!(
    u32,
    word,
    u32::rotate_left,
    u32::reverse_bits,
    |[a, b, c, d]: [u8; 4]| [d, c, b, a]
);
width!(
    u64,
    wide,
    u32::rotate_right,
    |x: u64| {
        // The wide permutation omits the 16-bit swap in each reversed half.
        let reversed = x.reverse_bits();
        let lo = 0x0000_ffff_0000_ffff;
        ((reversed & lo) << 16) | ((reversed >> 16) & lo)
    },
    |[a, b, c, d, e, f, g, h]: [u8; 8]| [f, e, h, g, b, a, d, c]
);

macro_rules! bytes {
    ($($step:ident),+) => {
        &const { tables::Table::new(&[$(tables::Op::$step),+]) }
    };
}

type Kernel = fn(&mut [u8], usize, u32);

macro_rules! programs {
    ($($version:literal $addend:literal => $($op:ident($($index:expr)?)).+;)+) => {
        impl Transform {
            /// Exact payload branches, with the measured columns first.
            pub const BRANCHES: &'static [&'static str] = &[$(concat!("++Ares-Core+release-", $version)),+];
        }

        const RUN: [Kernel; Transform::BRANCHES.len()] = [$(
            |dst, bits, seed| run(dst, bits, seed, $addend,
                |x, key| Word::<u64>(x, key)$(.$op($($index)?))+.0,
                |x, key| Word::<u32>(x, key)$(.$op($($index)?))+.0,
                |x, key| Word::<u8>(x, key)$(.$op($($index)?))+.0),
        )+];

        #[test]
        fn profiles_follow_the_build_registry() {
            assert_eq!(&Transform::BRANCHES[..BUILDS.len()], BUILDS);
            assert_eq!(&Transform::BRANCHES[BUILDS.len()..], BuildId::SHARED_BRANCHES);
            for (i, branch) in Transform::BRANCHES.iter().enumerate() {
                assert_eq!(Transform::require(branch).unwrap().profile as usize, i);
            }
        }
    }
}

programs! {
    "11.06" 0x3325_e3bd => add(8).lookup(bytes!(Map)).xor(6).lookup(bytes!(Map, Map, Rev, Pairs));
    "11.07" 0x17b0_77d3 => xor(8).lookup(bytes!(Map, Rev, Flip, Pairs)).xor(1);
    "11.08" 0xacf2_cdff => flip().right(7).left(6).left(5).sub(2).pairs();
    "11.09" 0x12cf_14e5 => lookup(bytes!(Map)).xor(7).xor(6).pairs().left(3).pairs().xor(1);
    "11.10" 0x34e9_d3ec => sub(8).xor(7).sub(6).left(5).sub(4).lookup(bytes!(Rev, Map, Flip));
    "11.11" 0xc444_5c41 => xor(8).lookup(bytes!(Map)).left(6).lookup(bytes!(Pairs, Map)).left(1);
    "12.00" 0x7087_6679 => right(8).rev().xor(6).sub(5).xor(4).xor(3).flip();
    "12.01" 0x13fd_d831 => lookup(bytes!(Map)).xor(7).sub(6).pairs().left(4).lookup(bytes!(Map)).xor(2).add(1);
    "12.02" 0x9830_d09d => left(8).right(7).lookup(bytes!(Rev, Pairs, Map, Rev)).sub(2).rev();
    "12.03" 0x33d5_9dff => pairs().sub(7).add(6).left(5).left(4).lookup(bytes!(Map)).left(2).add(1);
    "12.04" 0xa568_4b42 => right(8).right(7).left(6).right(5).add(4).lookup(bytes!(Map)).left(1);
    "12.05" 0xc21d_548c => right(8).flip().rev().sub(4).right(3).lookup(bytes!(Map, Flip));
    "12.06" 0x8d68_6ca6 => xor(8).right(7).sub(6).rev().left(3).rev().sub(1);
    "12.07" 0x2d21_d7c3 => xor(8).add(7).xor(6).lookup(bytes!(Pairs, Map)).sub(3);
    "12.08" 0xce2e_33e5 => left(7).lookup(bytes!(Map)).xor(4).rev().add(2).right(1);
    "12.09" 0x7ff2_feec => left(8).xor(7).left(6).left(5).flip().xor(3).left(2).left(1);
    "12.10" 0x12fd_0ee5 => right(8).pairs().sub(6).right(5).xor(4).pairs();
    "12.11" 0x409d_36a3 => right(8).pairs().add(6).rev().sub(4).sub(3).sub(2).pairs();
    "13.00" 0x2949_b6ef => add(8).rev().add(6).flip().xor(3).lookup(bytes!(Map)).right(1);
    "13.01" 0xe62f_cd5c => flip().pairs().xor(5).right(4).flip().add(1);
    "13.02" 0x9e81_a37c => lookup(bytes!(Map, Rev)).sub(6).flip().rev().left(3).right(2);
    "13.04" 0x076d_c658 => right(7).xor(6).sub(5).pairs().add(3).add(2).left(1);
    "13.05" 0x48c2_6613 => xor(8).sub(7).left(6).sub(5).xor(4).xor(3).left(2).left(1);
    "13.06" 0xe974_593c => pairs().xor(7).lookup(bytes!(Pairs, Rev, Map, Flip)).add(2).lookup(bytes!(Map));
    "13.08" 0x3c17_a9fa => add(8).rev().left(6).lookup(bytes!(Map)).right(4).lookup(bytes!(Map, Map, Rev));
    "13.09" 0x7e8c_b50f => add(8).add(7).lookup(bytes!(Map)).sub(5).pairs().sub(3).lookup(bytes!(Map, Rev));
    "13.10" 0x2c24_9eb3 => sub(8).flip().left(6).pairs().xor(3).flip().sub(1);
    "13.11" 0x1a9c_e28d => pairs().left(6).left(5).sub(4).left(3).pairs();
    "china-13.11" 0x801d_636c => xor(8).sub(7).left(6).add(5).lookup(bytes!(Map)).sub(3).xor(2).pairs();

    // Regional profiles from BakaFT/vrfkit (china-release-support).
    "china-13.02" 0x9e70_cf19 => left(7).right(8).lookup(bytes!(Map, Pairs, Rev)).add(1);
    "china-13.04" 0xe920_64a1 => rev().xorc(6).add(4).add(3).add(2).xorc(1);
    "china-13.05" 0xf677_61c9 => add(8).left(4).left(6).right(2).right(7).sub(1);
    "china-13.08" 0x4a67_f535 => flip().pairs().add(5).sub(7).lookup(bytes!(Map)).xor(3);
    "china-13.09" 0x350f_7d3f => flip().sub(6).rev().add(4).lookup(bytes!(Rev, Map));

    // ValorantReplayParser, ValorantSeededTransformChina13_10.cs (MIT).
    "china-13.10" 0x6ed9_9667 => right(7).pairs().sub(5).rev().sub(3);
}
