//! Exact page epochs with reusable, version-qualified block validation.
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

const BLOCK_PAGES: usize = 256;

struct Block {
    generation: u64,
    pages: [u64; BLOCK_PAGES],
}

#[derive(Default)]
pub(in crate::host) struct PageEpochs {
    blocks: HashMap<usize, Box<Block>>,
    clock: u64,
}

struct Snapshot {
    first: usize,
    pages: Vec<u64>,
    // A positive exact comparison may be shared by clones of this same
    // immutable snapshot. It never replaces native-range observation.
    validated: Vec<AtomicU64>,
    validated_clock: AtomicU64,
}

#[derive(Clone)]
pub(super) struct Stamp(Arc<Snapshot>);

impl PageEpochs {
    /// One locked write boundary can advance every touched page together.
    /// Exact page epochs remain independent of untouched neighbours.
    pub(super) fn written_range(&mut self, first: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.clock = self
            .clock
            .checked_add(1)
            .expect("CPU write clock exhausted");
        let mut page = first;
        let mut left = count;
        while left != 0 {
            let offset = page % BLOCK_PAGES;
            let len = left.min(BLOCK_PAGES - offset);
            let block = self.blocks.entry(page / BLOCK_PAGES).or_insert_with(|| {
                Box::new(Block {
                    generation: 0,
                    pages: [0; BLOCK_PAGES],
                })
            });
            block.pages[offset..offset + len].fill(self.clock);
            block.generation = self.clock;
            page += len;
            left -= len;
        }
    }

    pub(super) fn checkpoint(&self) -> u64 {
        self.clock
    }

    /// Native writes in the exact requested pages must already be harvested.
    pub(super) fn unchanged_since(&self, first: usize, count: usize, clock: u64) -> bool {
        if clock > self.clock {
            return false;
        }
        if clock == self.clock {
            return true;
        }
        let mut page = first;
        let mut left = count;
        while left != 0 {
            let offset = page % BLOCK_PAGES;
            let len = left.min(BLOCK_PAGES - offset);
            if self.blocks.get(&(page / BLOCK_PAGES)).is_some_and(|block| {
                block.generation > clock
                    && block.pages[offset..offset + len]
                        .iter()
                        .any(|&written| written > clock)
            }) {
                return false;
            }
            page += len;
            left -= len;
        }
        true
    }

    pub(super) fn stamp(&self, first: usize, count: usize) -> Stamp {
        let mut pages = Vec::with_capacity(count);
        let mut validated = Vec::with_capacity(count.div_ceil(BLOCK_PAGES) + 1);
        let mut page = first;
        let mut left = count;
        while left != 0 {
            let offset = page % BLOCK_PAGES;
            let len = left.min(BLOCK_PAGES - offset);
            let generation = if let Some(block) = self.blocks.get(&(page / BLOCK_PAGES)) {
                pages.extend_from_slice(&block.pages[offset..offset + len]);
                block.generation
            } else {
                pages.extend(std::iter::repeat_n(0, len));
                0
            };
            validated.push(AtomicU64::new(generation));
            page += len;
            left -= len;
        }
        Stamp(Arc::new(Snapshot {
            first,
            pages,
            validated,
            validated_clock: AtomicU64::new(self.clock),
        }))
    }

    /// Compare only pages of an original immutable stamp; never resnapshot.
    pub(super) fn unchanged_subset(&self, stamp: &Stamp, first: usize, count: usize) -> bool {
        let snapshot = &stamp.0;
        let Some(offset) = first.checked_sub(snapshot.first) else {
            return false;
        };
        let Some(end) = offset
            .checked_add(count)
            .filter(|&end| end <= snapshot.pages.len())
        else {
            return false;
        };
        if snapshot.validated_clock.load(Ordering::Relaxed) == self.clock {
            return true;
        }
        let mut page = first;
        let mut copied = offset;
        while copied != end {
            let block_index = page / BLOCK_PAGES;
            let block_offset = page % BLOCK_PAGES;
            let len = (end - copied).min(BLOCK_PAGES - block_offset);
            let block = self.blocks.get(&block_index);
            let generation = block.map_or(0, |block| block.generation);
            let validated = &snapshot.validated[block_index - snapshot.first / BLOCK_PAGES];
            if validated.load(Ordering::Relaxed) != generation {
                let Some(block) = block else { return false };
                if block.pages[block_offset..block_offset + len]
                    != snapshot.pages[copied..copied + len]
                {
                    return false;
                }
                let original_lo = snapshot.first.max(block_index * BLOCK_PAGES);
                let original_hi =
                    (snapshot.first + snapshot.pages.len()).min((block_index + 1) * BLOCK_PAGES);
                // A clipped comparison cannot certify the rest of the
                // original stamp's block. Share only complete positive proofs.
                if page == original_lo && page + len == original_hi {
                    validated.store(generation, Ordering::Relaxed);
                }
            }
            page += len;
            copied += len;
        }
        if offset == 0 && end == snapshot.pages.len() {
            snapshot
                .validated_clock
                .store(self.clock, Ordering::Relaxed);
        }
        true
    }

    /// The caller must validate the mapping and observe native writes first.
    pub(super) fn unchanged(&self, stamp: &Stamp) -> bool {
        self.unchanged_subset(stamp, stamp.0.first, stamp.0.pages.len())
    }
}
