//! Guest-address and name maps on the NVN call and GPU replay path.
//!
//! Keys are process-local object ids, queue addresses, and pipeline or
//! descriptor identities looked up per call or per draw. Multiply-rotate
//! hashing (the same mix rustc uses for `FxHasher`) avoids SipHash on every
//! lookup. It is not collision-resistant; these keys do not need that.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Clone, Copy, Default)]
pub(in crate::native) struct FastHasher(u64);

impl Hasher for FastHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut chunks = bytes.chunks_exact(8);
        for chunk in chunks.by_ref() {
            let word = u64::from_le_bytes(chunk.try_into().unwrap());
            self.add(word);
        }
        let tail = chunks.remainder();
        if !tail.is_empty() {
            let mut last = [0u8; 8];
            last[..tail.len()].copy_from_slice(tail);
            self.add(u64::from_le_bytes(last));
        }
    }

    fn write_u64(&mut self, value: u64) {
        self.add(value);
    }

    fn finish(&self) -> u64 {
        // Maps index buckets by the low bits. The multiply leaves those bits
        // zero for a 64-byte-aligned key, so one such map used 64 of 4096
        // buckets. The high bits are mixed; bring them down.
        self.0.rotate_left(26)
    }
}

impl FastHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

pub(in crate::native) type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<FastHasher>>;
