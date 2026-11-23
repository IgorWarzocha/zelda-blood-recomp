//! The invocation owns only changed words of a zero-initialized bank. The
//! native root writer supplies the full guest-declared size and zero tail.
use std::sync::Arc;

#[derive(Clone)]
pub(in crate::graphics::guest_shaders) enum Payload {
    Dense(Arc<[u8]>),
    Sparse(Arc<Patch>),
}

#[derive(PartialEq)]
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
    pub fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => Arc::ptr_eq(a, b) || a == b,
            (Self::Sparse(a), Self::Sparse(b)) => Arc::ptr_eq(a, b) || a == b,
            _ => false,
        }
    }

    /// Physical consumers retain the declared length, but an unindexed native
    /// interface can prove a smaller read prefix. Logical captures stay whole.
    pub fn same_prefix(&self, other: &Self, prefix: usize, ignored: Option<u32>) -> bool {
        if self.len() != other.len() {
            return false;
        }
        let prefix = prefix.min(self.len());
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => {
                Arc::ptr_eq(a, b)
                    || match ignored.map(|at| at as usize) {
                        Some(at) if at < prefix => {
                            a[..at] == b[..at]
                                && a[(at + 4).min(prefix)..prefix]
                                    == b[(at + 4).min(prefix)..prefix]
                        }
                        _ => a[..prefix] == b[..prefix],
                    }
            }
            (Self::Sparse(a), Self::Sparse(b)) => {
                Arc::ptr_eq(a, b)
                    || a.words
                        .iter()
                        .take_while(|(at, _)| usize::from(*at) < prefix)
                        .filter(|(at, _)| Some(u32::from(*at)) != ignored)
                        .eq(b
                            .words
                            .iter()
                            .take_while(|(at, _)| usize::from(*at) < prefix)
                            .filter(|(at, _)| Some(u32::from(*at)) != ignored))
            }
            _ => false,
        }
    }

    pub fn publish(
        &self,
        publication: &mut nvn::DataPublication,
        device: &nvn::Preparation,
        prefix: usize,
        ignored: Option<u32>,
    ) -> Result<nvn::PhysicalSlice, nvn::Error> {
        match self {
            Self::Dense(bytes) => publication.publish(
                device,
                bytes.len(),
                bytes
                    .chunks_exact(4)
                    .take(prefix.div_ceil(4))
                    .enumerate()
                    .map(|(i, bytes)| {
                        (
                            (i * 4) as u32,
                            u32::from_le_bytes(bytes.try_into().unwrap()),
                        )
                    })
                    .filter(|(at, _)| (*at as usize) < prefix && Some(*at) != ignored),
            ),
            Self::Sparse(patch) => publication.publish(
                device,
                patch.len,
                patch
                    .words
                    .iter()
                    .take_while(|(at, _)| usize::from(*at) < prefix)
                    .map(|&(at, word)| (u32::from(at), word))
                    .filter(|(at, _)| (*at as usize) < prefix && Some(*at) != ignored),
            ),
        }
    }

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
