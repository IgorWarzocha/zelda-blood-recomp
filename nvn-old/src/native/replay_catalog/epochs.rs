//! Exact point mutation stamps, including deleted definitions. Sparse blocks
//! answer directory ranges without hashing every registered slot again.
use std::collections::BTreeMap;

struct Block {
    slots: Box<[u64; 256]>,
    maximum: u64,
}

#[derive(Default)]
pub(super) struct Epochs(BTreeMap<(u64, u64), Block>);

impl Epochs {
    pub(super) fn write(&mut self, domain: u64, point: u64, epoch: u64) {
        let block = self
            .0
            .entry((domain, point / 256))
            .or_insert_with(|| Block {
                slots: Box::new([0; 256]),
                maximum: 0,
            });
        block.slots[(point % 256) as usize] = epoch;
        block.maximum = block.maximum.max(epoch);
    }
    pub(super) fn version(&self, ranges: &[(u64, u64, u64)]) -> u64 {
        let mut version = 0;
        for &(domain, start, end) in ranges {
            if start >= end {
                continue;
            }
            for (&(_, index), block) in self
                .0
                .range((domain, start / 256)..=(domain, (end - 1) / 256))
            {
                let base = index * 256;
                let lo = start.saturating_sub(base).min(256) as usize;
                let hi = end.saturating_sub(base).min(256) as usize;
                version = version.max(if lo == 0 && hi == 256 {
                    block.maximum
                } else {
                    block.slots[lo..hi].iter().copied().max().unwrap_or(0)
                });
            }
        }
        version
    }
}

pub(in crate::native) trait TrackedKey {
    const INDEX_DIRECTORY: bool = false;
    fn location(&self) -> (u64, u64);
}
impl TrackedKey for u64 {
    fn location(&self) -> (u64, u64) {
        (0, *self)
    }
}
impl TrackedKey for crate::native::descriptor_slot::Key {
    const INDEX_DIRECTORY: bool = true;
    fn location(&self) -> (u64, u64) {
        (self.storage, self.offset / 32)
    }
}
