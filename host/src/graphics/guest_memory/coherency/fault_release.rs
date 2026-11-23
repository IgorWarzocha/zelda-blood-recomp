//! Native faults nominate only the raw fragments they actually need to publish.
//! Later writers can release matching fragments in their original submission.
use super::{CpuSpan, Pool};
use std::{collections::BTreeMap, ops::Range};

const SLOTS: usize = 4096;
const PER_SUBMISSION: usize = 512;
const PER_PAGE: usize = 8;

#[derive(Default)]
pub(super) struct Demand(BTreeMap<(u64, u64), Vec<Range<u64>>>);

impl Demand {
    pub(super) fn remember(&mut self, pool: &Pool, range: Range<u64>) {
        let key = (pool.serial, page_of(range.start));
        if self.0.len() >= SLOTS && !self.0.contains_key(&key) {
            return;
        }
        let slots = self.0.entry(key).or_default();
        let first = slots.partition_point(|slot| slot.end < range.start);
        if slots
            .get(first)
            .is_some_and(|slot| slot.start <= range.start && slot.end >= range.end)
        {
            return;
        }
        let end = slots.partition_point(|slot| slot.start <= range.end);
        if first == end && slots.len() == PER_PAGE {
            return;
        }
        let merged = if first < end {
            range.start.min(slots[first].start)..range.end.max(slots[end - 1].end)
        } else {
            range
        };
        slots.splice(first..end, [merged]);
    }

    pub(super) fn retire(&mut self, serial: u64) {
        self.0.retain(|&(pool, _), _| pool != serial);
    }

    pub(super) fn destinations(&self, writes: &[CpuSpan]) -> Vec<nvn::PhysicalSlice> {
        let mut selected = Vec::new();
        if self.0.is_empty() {
            return selected;
        }
        for write in writes {
            let pool = &write.pool;
            if !pool.direct_publication(true) {
                continue;
            }
            for (_, ranges) in self
                .0
                .range((pool.serial, page_of(write.range.start))..(pool.serial, write.range.end))
            {
                for range in ranges {
                    let start = range.start.max(write.range.start);
                    let end = range.end.min(write.range.end);
                    if start < end
                        && let Ok(span) = pool.cpu_slice(start, end - start)
                    {
                        selected.push(span);
                        if selected.len() == PER_SUBMISSION {
                            return selected;
                        }
                    }
                }
            }
        }
        selected
    }
}

fn page_of(address: u64) -> u64 {
    address & !(memory::PAGE_SIZE - 1)
}
