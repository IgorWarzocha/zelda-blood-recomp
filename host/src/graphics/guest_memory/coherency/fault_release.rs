//! Native faults nominate only the raw fragments they actually need to publish.
//! Later writers can release matching fragments in their original submission.
use super::{CpuSpan, Pool};
use std::{collections::BTreeMap, ops::Range};

// One bit per observed byte, including unaligned and subword writes.
const PAGE_BYTES: usize = memory::PAGE_SIZE as usize;
const WORD_BITS: usize = u64::BITS as usize;
const PAGES: usize = 4096;
const PER_SUBMISSION: usize = 1024;

#[derive(Default)]
pub(super) struct Demand(BTreeMap<(u64, u64), Box<Page>>);

struct Page([u64; PAGE_BYTES / WORD_BITS]);

impl Page {
    fn include(&mut self, start: usize, end: usize) {
        let mut at = start;
        while at < end {
            let word = &mut self.0[at / WORD_BITS];
            let lo = at % WORD_BITS;
            let bits = (end - at).min(WORD_BITS - lo);
            *word |= (!0u64 >> (WORD_BITS - bits)) << lo;
            at += bits;
        }
    }

    fn next(&self, start: usize, end: usize, set: bool) -> usize {
        if start == end {
            return end;
        }
        let invert = if set { 0 } else { !0u64 };
        let mut index = start / WORD_BITS;
        let mut bits = (self.0[index] ^ invert) & (!0u64 << (start % WORD_BITS));
        while bits == 0 {
            index += 1;
            if index * WORD_BITS >= end {
                return end;
            }
            bits = self.0[index] ^ invert;
        }
        (index * WORD_BITS + bits.trailing_zeros() as usize).min(end)
    }

    fn runs(&self, start: usize, end: usize) -> impl Iterator<Item = Range<usize>> + '_ {
        let mut cursor = start;
        std::iter::from_fn(move || {
            let lo = self.next(cursor, end, true);
            if lo == end {
                return None;
            }
            cursor = self.next(lo, end, false);
            Some(lo..cursor)
        })
    }
}

impl Demand {
    pub(super) fn remember(&mut self, page: u64, ranges: &[(u64, Range<u64>)]) {
        let mut declined = 0;
        for group in ranges.chunk_by(|a, b| a.0 == b.0) {
            let key = (group[0].0, page);
            let full = self.0.len() == PAGES;
            let slot = match self.0.entry(key) {
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) if !full => {
                    slot.insert(Box::new(Page([0; PAGE_BYTES / WORD_BITS])))
                }
                _ => {
                    declined += group.len();
                    continue;
                }
            };
            for (_, range) in group {
                slot.include((range.start - page) as usize, (range.end - page) as usize);
            }
        }
        if !ranges.is_empty() && platform::frame_trace::event_enabled("nvn_fault_release_demand") {
            platform::frame_trace::event(
                "nvn_fault_release_demand",
                format_args!(
                    "page={page} ranges={} declined={declined} retained_pages={}",
                    ranges.len(),
                    self.0.len()
                ),
            );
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
        'writes: for write in writes {
            let pool = &write.pool;
            if !pool.direct_publication(true) {
                continue;
            }
            let mut pending: Option<Range<u64>> = None;
            let pages = self
                .0
                .range((pool.serial, page_of(write.range.start))..(pool.serial, write.range.end));
            for ((_, page), demand) in pages {
                let lo = write.range.start.saturating_sub(*page) as usize;
                let hi = (write.range.end - page).min(memory::PAGE_SIZE) as usize;
                for part in demand.runs(lo, hi) {
                    let range = page + part.start as u64..page + part.end as u64;
                    if let Some(last) = pending.as_mut()
                        && last.end == range.start
                    {
                        last.end = range.end;
                        continue;
                    }
                    if let Some(old) = pending.replace(range)
                        && !push(&mut selected, pool, old)
                    {
                        break 'writes;
                    }
                }
            }
            if let Some(old) = pending
                && !push(&mut selected, pool, old)
            {
                break;
            }
        }
        selected
    }
}

fn push(selected: &mut Vec<nvn::PhysicalSlice>, pool: &Pool, range: Range<u64>) -> bool {
    let Ok(span) = pool.cpu_slice(range.start, range.end - range.start) else {
        return true;
    };
    if selected.len() == PER_SUBMISSION {
        platform::frame_trace::event(
            "nvn_fault_release_budget",
            format_args!("barriers={PER_SUBMISSION}"),
        );
        return false;
    }
    selected.push(span);
    true
}

fn page_of(address: u64) -> u64 {
    address & !(memory::PAGE_SIZE - 1)
}
