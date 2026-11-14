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

#[derive(Debug)]
struct Snapshot {
    first: usize,
    pages: Vec<u64>,
    // A positive exact comparison may be shared by clones of this same
    // immutable snapshot. It never replaces native-range observation.
    validated: Vec<AtomicU64>,
}

#[derive(Clone, Debug)]
pub(super) struct Stamp(Arc<Snapshot>);

impl Stamp {
    pub(super) fn matches_subset(&self, other: &Self, first: usize, count: usize) -> bool {
        let Some(end) = first.checked_add(count) else {
            return false;
        };
        let a = &self.0;
        let b = &other.0;
        if count == 0
            || first < a.first
            || first < b.first
            || end > a.first + a.pages.len()
            || end > b.first + b.pages.len()
        {
            return false;
        }
        a.pages[first - a.first..end - a.first] == b.pages[first - b.first..end - b.first]
    }

    pub(super) fn retained_len(&self) -> usize {
        std::mem::size_of::<Snapshot>()
            .saturating_add(
                self.0
                    .pages
                    .capacity()
                    .saturating_mul(std::mem::size_of::<u64>()),
            )
            .saturating_add(
                self.0
                    .validated
                    .capacity()
                    .saturating_mul(std::mem::size_of::<AtomicU64>()),
            )
    }
}

impl PageEpochs {
    pub(super) fn written(&mut self, page: usize) {
        self.clock = self
            .clock
            .checked_add(1)
            .expect("CPU write clock exhausted");
        let block = self.blocks.entry(page / BLOCK_PAGES).or_insert_with(|| {
            Box::new(Block {
                generation: 0,
                pages: [0; BLOCK_PAGES],
            })
        });
        block.pages[page % BLOCK_PAGES] = self.clock;
        block.generation = self.clock;
    }

    pub(super) fn checkpoint(&self) -> u64 {
        self.clock
    }

    /// Native writes in the exact requested pages must already be harvested.
    pub(super) fn unchanged_since(&self, first: usize, count: usize, clock: u64) -> bool {
        if clock > self.clock {
            return false;
        }
        let mut page = first;
        let mut left = count;
        while left != 0 {
            let offset = page % BLOCK_PAGES;
            let len = left.min(BLOCK_PAGES - offset);
            if self.blocks.get(&(page / BLOCK_PAGES)).is_some_and(|block| {
                block.pages[offset..offset + len]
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
        }))
    }

    /// The caller must validate the mapping and observe native writes first.
    pub(super) fn unchanged(&self, stamp: &Stamp) -> bool {
        let snapshot = &stamp.0;
        let mut page = snapshot.first;
        let mut copied = 0;
        for validated in &snapshot.validated {
            let offset = page % BLOCK_PAGES;
            let len = (snapshot.pages.len() - copied).min(BLOCK_PAGES - offset);
            let block = self.blocks.get(&(page / BLOCK_PAGES));
            let generation = block.map_or(0, |block| block.generation);
            if validated.load(Ordering::Relaxed) != generation {
                let Some(block) = block else { return false };
                // Writes outside a partial stamp do not invalidate it. Never
                // turn a changed block into a widened CPU overwrite claim.
                if block.pages[offset..offset + len] != snapshot.pages[copied..copied + len] {
                    return false;
                }
                // HostMap mutations are exclusive. The atomic only allows
                // immutable stamp clones to share this positive check safely.
                validated.store(generation, Ordering::Relaxed);
            }
            page += len;
            copied += len;
        }
        copied == snapshot.pages.len()
    }
}
