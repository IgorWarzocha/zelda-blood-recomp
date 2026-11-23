//! Native faults nominate only the raw fragments they actually need to publish.
//! Later writers can release matching fragments in their original submission.
use super::{CpuSpan, Pool};
use std::{collections::BTreeMap, ops::Range};

const SLOTS: usize = 4096;
const PER_SUBMISSION: usize = 512;

#[derive(Default)]
pub(super) struct Demand(BTreeMap<(u64, u64), u64>);

impl Demand {
    pub(super) fn remember(&mut self, pool: &Pool, range: Range<u64>) {
        let key = (pool.serial, range.start);
        if self.0.len() < SLOTS || self.0.contains_key(&key) {
            self.0.insert(key, range.end);
        }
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
            for (&(_, start), &end) in self
                .0
                .range((pool.serial, write.range.start)..(pool.serial, write.range.end))
            {
                let page = start & !(memory::PAGE_SIZE - 1);
                if start == write.range.start.max(page)
                    && end == write.range.end.min(page + memory::PAGE_SIZE)
                    && let Ok(span) = pool.cpu_slice(start, end - start)
                {
                    selected.push(span);
                    if selected.len() == PER_SUBMISSION {
                        return selected;
                    }
                }
            }
        }
        selected
    }
}
