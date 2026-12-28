//! Serialize invented, unencrypted content blocks for the two 13.11 profiles.
//! The wire format advances once per 64-bit word, optional 32-bit word
//! and full byte. Padding would change both the seed and the RPC count.
use vrf_testkit::{pack, unpack};
use vrf_transform::{
    SeededTransform,
    helpers::*,
    sbox::*,
    seed_for,
    versions::{V13_11, VChina13_11},
};

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum Build {
    #[default]
    Global,
    China,
}

impl Build {
    pub fn branch(self) -> &'static str {
        match self {
            Self::Global => V13_11::BRANCH,
            Self::China => VChina13_11::BRANCH,
        }
    }

    pub fn encode(self, actor: u32, bits: &[bool]) -> Vec<bool> {
        let mut bytes = pack(bits);
        let mut state = seed_for(bits.len(), actor);
        let (mut a, tail) = match self {
            Self::Global => (V13_11::initial_prng_a(state), V13_11::TAIL_XOR),
            Self::China => (VChina13_11::initial_prng_a(state), VChina13_11::TAIL_XOR),
        };
        let mut b = initial_prng_b(state);
        let (mut whole, last) = bytes.split_at_mut(bits.len() / 8);
        macro_rules! words {
            ($t:ty,$size:literal,$key:expr,$swap:ident,$table:ident,$xor:expr) => {
                while whole.len() >= $size {
                    let (part, rest) = whole.split_at_mut($size);
                    let key = $key;
                    let rot = |k| key(k) % (<$t>::BITS - 1) + 1;
                    let v = $swap(<$t>::from_le_bytes(part.try_into().unwrap()));
                    let out = match self {
                        Self::Global => $swap(
                            v.rotate_right(rot(3))
                                .wrapping_add(key(4) as $t)
                                .rotate_right(rot(5))
                                .rotate_right(rot(6)),
                        ),
                        Self::China => {
                            let x = (v ^ ($xor)(key(2))).wrapping_add(key(3) as $t);
                            let y =
                                <$t>::from_le_bytes(x.to_le_bytes().map(|c| $table[c as usize]));
                            y.wrapping_sub(key(5) as $t)
                                .rotate_right(rot(6))
                                .wrapping_add(key(7) as $t)
                                ^ ($xor)(key(8))
                        }
                    };
                    part.copy_from_slice(&out.to_le_bytes());
                    whole = rest;
                    advance_state(&mut state, &mut a, &mut b);
                }
            };
        }
        words!(
            u64,
            8,
            |k| state.rotate_right(k),
            swap_adjacent_bits_u64,
            CHINA64,
            |x: u32| !u64::from(x)
        );
        words!(
            u32,
            4,
            |k| state.rotate_left(k),
            swap_adjacent_bits_u32,
            CHINA32,
            |x| x
        );
        words!(
            u8,
            1,
            |k| state.wrapping_mul(11u32.pow(k)),
            swap_adjacent_bits_u8,
            CHINA8,
            |x| x as u8
        );
        if let Some(c) = last.first_mut() {
            *c ^= state as u8 ^ tail;
        }
        let mut out = unpack(&bytes);
        out.truncate(bits.len());
        out
    }
}

const fn wire_table(table: &[u8; 256]) -> [u8; 256] {
    let mut out = [0; 256];
    let mut i = 0;
    while i < 256 {
        out[table[i] as usize] = i as u8;
        i += 1;
    }
    out
}
static CHINA64: [u8; 256] = wire_table(&SBOX_64);
static CHINA32: [u8; 256] = wire_table(&SBOX_32);
static CHINA8: [u8; 256] = wire_table(&SBOX_8);

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_tail_width_round_trips() {
        for build in [Build::Global, Build::China] {
            let version = vrf_transform::TransformVersion::require(build.branch()).unwrap();
            for n in 1..=256 {
                let bits: Vec<_> = (0..n).map(|i| (i * 13 + n) % 17 < 9).collect();
                let mut out = pack(&build.encode(40, &bits));
                version.apply(&mut out, n, seed_for(n, 40)).unwrap();
                assert_eq!(out, pack(&bits));
            }
        }
    }
}
