#![forbid(unsafe_code)]

//! Deterministic non-cryptographic hashing for local replay lookups.
//! These maps assume local inputs and finite admission limits.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

pub type FxHashMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
pub type FxHashSet<T> = HashSet<T, BuildHasherDefault<FxHasher>>;

/// Fx-style word mixing, with a final rotation for dense integer keys.
#[derive(Default, Clone, Debug)]
pub struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0.rotate_left(20)
    }

    #[inline]
    fn write_u64(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_u32(&mut self, word: u32) {
        self.write_u64(word.into());
    }

    #[inline]
    fn write_u16(&mut self, word: u16) {
        self.write_u64(word.into());
    }

    #[inline]
    fn write_u8(&mut self, word: u8) {
        self.write_u64(word.into());
    }

    #[inline]
    fn write_usize(&mut self, word: usize) {
        self.write_u64(word as u64);
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for word in &mut words {
            self.write_u64(u64::from_le_bytes(word.try_into().expect("complete word")));
        }
        let mut rest = words.remainder();
        if let Some((a, tail)) = rest.split_first_chunk::<4>() {
            self.write_u32(u32::from_le_bytes(*a));
            rest = tail;
        }
        if let Some((b, tail)) = rest.split_first_chunk::<2>() {
            self.write_u16(u16::from_le_bytes(*b));
            rest = tail;
        }
        if let [byte] = rest {
            self.write_u8(*byte);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_keys_and_string_chunks_use_the_same_little_endian_words() {
        let mut keys = FxHasher::default();
        let mut bytes = FxHasher::default();
        keys.write_u64(0x8877_6655_4433_2211);
        keys.write_u32(0xccbb_aa99);
        keys.write_u16(0xeedd);
        keys.write_u8(0xff);
        bytes.write(&[
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
            0xff,
        ]);
        assert_eq!(keys.finish(), bytes.finish());
    }
}
