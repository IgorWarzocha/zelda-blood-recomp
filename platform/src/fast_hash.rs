//! Fast non-cryptographic hasher for internal host/compiler lookup tables.
use std::{
    collections::{HashMap, HashSet},
    hash::{BuildHasherDefault, Hasher},
};

const K: u64 = 0x517cc1b727220a95;

/// FxHash-style 64-bit hasher. Not DoS-resistant; for internal keys only.
#[derive(Default)]
pub struct FastHasher(u64);

impl FastHasher {
    #[inline]
    fn add_word(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(K);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            self.add_word(u64::from_ne_bytes(chunk.try_into().unwrap()));
        }
        let rem = chunks.remainder();
        if rem.len() >= 4 {
            let (head, tail) = rem.split_at(4);
            self.add_word(u32::from_ne_bytes(head.try_into().unwrap()) as u64);
            if tail.len() >= 2 {
                let (h2, t2) = tail.split_at(2);
                self.add_word(u16::from_ne_bytes(h2.try_into().unwrap()) as u64);
                if let Some(&b) = t2.first() {
                    self.add_word(b as u64);
                }
            } else if let Some(&b) = tail.first() {
                self.add_word(b as u64);
            }
        } else if rem.len() >= 2 {
            let (head, tail) = rem.split_at(2);
            self.add_word(u16::from_ne_bytes(head.try_into().unwrap()) as u64);
            if let Some(&b) = tail.first() {
                self.add_word(b as u64);
            }
        } else if let Some(&b) = rem.first() {
            self.add_word(b as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_word(i);
    }

    #[inline]
    fn write_u128(&mut self, i: u128) {
        self.add_word(i as u64);
        self.add_word((i >> 64) as u64);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.add_word(i as u32 as u64);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.add_word(i as u64);
    }
}

pub type FastBuildHasher = BuildHasherDefault<FastHasher>;
pub type FastHashMap<K, V> = HashMap<K, V, FastBuildHasher>;
pub type FastHashSet<T> = HashSet<T, FastBuildHasher>;
