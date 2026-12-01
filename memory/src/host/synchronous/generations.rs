//! The history owner indexes only pages still awaiting original-byte preservation.
use super::{GenerationMapping, ReadGeneration};
use crate::host::cpu_watch::Retirements;
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

mod index;

struct Entry {
    generation: Weak<ReadGeneration>,
    ranges: BTreeMap<u64, u64>,
}

#[derive(Clone)]
pub(super) struct Owner {
    pub id: u64,
    pub generation: Arc<ReadGeneration>,
}

pub(super) struct Pending {
    pub start: u64,
    pub end: u64,
    pub owner: Owner,
}

#[derive(Default)]
pub(super) struct PendingGenerations {
    next: u64,
    entries: BTreeMap<u64, Entry>,
    index: index::Index,
    retired: Retirements,
}

impl PendingGenerations {
    pub(super) fn is_empty(&mut self) -> bool {
        self.reap();
        self.entries.is_empty()
    }

    /// Capture and index the already-protected normalized page union together.
    /// Weak ownership cannot extend captured-byte or guest-mapping lifetimes.
    pub(super) fn capture(
        &mut self,
        mappings: Vec<GenerationMapping>,
        ranges: &[(u64, u64)],
    ) -> Arc<ReadGeneration> {
        self.reap();
        if ranges.is_empty() {
            return Arc::new(ReadGeneration::new(mappings, None));
        }
        self.next = self
            .next
            .checked_add(1)
            .expect("CPU generation index exhausted");
        let id = self.next;
        let generation = Arc::new(ReadGeneration::new(
            mappings,
            Some(self.retired.register(id, ranges.len())),
        ));
        for &(start, end) in ranges {
            self.index.insert(start, end, id);
        }
        self.entries.insert(
            id,
            Entry {
                generation: Arc::downgrade(&generation),
                ranges: ranges.iter().copied().collect(),
            },
        );
        generation
    }

    pub(super) fn intersections(&mut self, start: u64, end: u64) -> Vec<Pending> {
        self.reap();
        let mut pending = Vec::new();
        // No population scan, owner map or scratch allocation on a miss.
        // A generation dying during this query is harmless: failed upgrades
        // grant no history authority, and its queued retirement runs next time.
        self.index.visit(start, end, |id, start, end| {
            if let Some(generation) = self.entries[&id].generation.upgrade() {
                pending.push(Pending {
                    start,
                    end,
                    owner: Owner { id, generation },
                });
            }
        });
        pending
    }

    /// Only successful original-byte saves retire intervals. A failed read or
    /// save leaves a conservative superset; it cannot authorize a later write.
    pub(super) fn saved(&mut self, id: u64, start: u64, end: u64) {
        let entry = self
            .entries
            .get_mut(&id)
            .expect("saved CPU generation indexed");
        let mut cursor = entry
            .ranges
            .range(..=start)
            .next_back()
            .filter(|(_, hi)| **hi > start)
            .map_or(start, |(&lo, _)| lo);
        while cursor < end {
            let Some((&lo, &hi)) = entry.ranges.range(cursor..end).next() else {
                break;
            };
            self.index.remove(lo, id);
            entry.ranges.remove(&lo);
            if lo < start {
                entry.ranges.insert(lo, start);
                self.index.insert(lo, start, id);
            }
            if hi > end {
                entry.ranges.insert(end, hi);
                self.index.insert(end, hi, id);
            }
            cursor = hi;
        }
        if entry.ranges.is_empty() {
            self.entries.remove(&id);
        }
    }

    fn reap(&mut self) {
        let Self {
            retired,
            entries,
            index,
            ..
        } = self;
        retired.drain(|id| {
            if let Some(entry) = entries.remove(&id) {
                for (start, _) in entry.ranges {
                    index.remove(start, id);
                }
            }
        });
    }
}
