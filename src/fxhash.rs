//! A fast, non-cryptographic hasher for the interpreter's own name tables.
//!
//! `std`'s default, SipHash, is built to resist an attacker choosing keys that
//! collide. The VM's globals, function table, and class caches are keyed by
//! names from the program's own source, so that protection buys nothing there
//! and SipHash was the largest single cost of a global lookup. This is the
//! multiply-rotate hash `rustc` uses for the same job (FxHash), inlined to
//! avoid a dependency for twenty lines.
//!
//! Do not use it for a table whose keys come from *input* — a dict built from
//! a JSON request, say — where SipHash's protection is the point.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

#[derive(Default, Clone, Copy)]
pub struct FxHasher {
    hash: u64,
}

impl FxHasher {
    #[inline]
    fn add(&mut self, word: u64) {
        self.hash = (self.hash.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while let Some((chunk, rest)) = bytes.split_first_chunk::<8>() {
            self.add(u64::from_le_bytes(*chunk));
            bytes = rest;
        }
        if let Some((chunk, rest)) = bytes.split_first_chunk::<4>() {
            self.add(u32::from_le_bytes(*chunk) as u64);
            bytes = rest;
        }
        for &byte in bytes {
            self.add(byte as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.add(n as u64);
    }

    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.hash
    }
}

/// A `HashMap` keyed by program names. Build one with `FastMap::default()`.
pub type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::hash::Hash;

    fn hash_of(s: &str) -> u64 {
        let mut h = FxHasher::default();
        s.hash(&mut h);
        h.finish()
    }

    #[test]
    fn every_byte_of_a_name_counts() {
        // Lengths that exercise the 8-byte, 4-byte, and single-byte paths.
        for name in ["a", "ab", "abcd", "abcde", "abcdefgh", "abcdefghijk"] {
            let mut changed = name.to_string().into_bytes();
            let last = changed.len() - 1;
            changed[last] ^= 1;
            assert_ne!(hash_of(name), hash_of(std::str::from_utf8(&changed).unwrap()), "{name}");
        }
    }

    #[test]
    fn a_map_finds_what_it_stored() {
        let mut map: FastMap<String, usize> = FastMap::default();
        for i in 0..1000 {
            map.insert(format!("name{i}"), i);
        }
        assert!((0..1000).all(|i| map[&format!("name{i}")] == i));
    }
}
