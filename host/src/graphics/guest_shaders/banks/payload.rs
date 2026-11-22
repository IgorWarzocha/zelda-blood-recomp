//! The invocation owns only changed words of a zero-initialized bank. The
//! native root writer supplies the full guest-declared size and zero tail.
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::graphics::guest_shaders) enum Payload {
    Dense(Arc<[u8]>),
    Sparse(Arc<Patch>),
}

pub(in crate::graphics::guest_shaders) struct Patch {
    len: usize,
    words: Vec<(u16, u32)>,
}

impl Patch {
    pub(super) fn new(len: usize, mut words: Vec<(u16, u32)>) -> Self {
        words.sort_unstable_by_key(|&(at, _)| at);
        debug_assert!(words.windows(2).all(|w| w[0].0 < w[1].0));
        Self { len, words }
    }

    fn at(&self, byte: usize) -> u32 {
        self.words
            .binary_search_by_key(&(byte as u16), |&(at, _)| at)
            .map_or(0, |index| self.words[index].1)
    }
}

impl Payload {
    pub fn len(&self) -> usize {
        match self {
            Self::Dense(bytes) => bytes.len(),
            Self::Sparse(patch) => patch.len,
        }
    }

    pub fn word(&self, byte: usize) -> Option<u32> {
        if byte.checked_add(4)? > self.len() {
            return None;
        }
        Some(match self {
            Self::Dense(bytes) => u32::from_le_bytes(bytes[byte..byte + 4].try_into().unwrap()),
            Self::Sparse(patch) => {
                let aligned = byte & !3;
                let bits = (byte & 3) * 8;
                let low = patch.at(aligned);
                if bits == 0 {
                    low
                } else {
                    low >> bits | patch.at(aligned + 4) << (32 - bits)
                }
            }
        })
    }

    /// The range is part of the new, zero-initialized root allocation.
    pub fn write_zeroed(&self, dst: &mut [u8]) {
        debug_assert_eq!(dst.len(), self.len());
        match self {
            Self::Dense(bytes) => dst.copy_from_slice(bytes),
            Self::Sparse(patch) => {
                for &(at, value) in &patch.words {
                    let at = usize::from(at);
                    dst[at..at + 4].copy_from_slice(&value.to_le_bytes());
                }
            }
        }
    }

    pub fn dense(&self) -> Arc<[u8]> {
        if let Self::Dense(bytes) = self {
            return bytes.clone();
        }
        let mut bytes = vec![0; self.len()];
        self.write_zeroed(&mut bytes);
        bytes.into()
    }
}
