//! Fault demand grants no authority, completion or backing lifetime.
//! Report scheduling keeps a complete actually blocked publication fragment.
use super::{Backing, Pool, residency};
use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const PAGE_BYTES: usize = memory::PAGE_SIZE as usize;
const WORD_BITS: usize = u64::BITS as usize;
const PAGES: usize = 4096;
const PER_SUBMISSION: usize = 1024;
const BLOCKED_PER_PAGE: usize = 16;

#[derive(Clone, Default)]
pub(super) struct Demand(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    pages: BTreeMap<(u64, u64), Box<Page>>,
    blocked_pages: usize,
}

struct Page {
    observed: Bytes,
    blocked: Vec<Range<usize>>,
    identity: Arc<()>,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            observed: Bytes([0; PAGE_BYTES / WORD_BITS]),
            blocked: Vec::new(),
            identity: Arc::new(()),
        }
    }
}

struct Bytes([u64; PAGE_BYTES / WORD_BITS]);

impl Bytes {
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

struct WaitingRange {
    key: (u64, u64),
    identity: Weak<()>,
    range: Range<usize>,
}

/// An exact native or SDK publication fragment, marked only when an actual
/// consumer waits. Weak tokens cannot resurrect a pool.
pub(super) struct BlockedRead {
    state: Weak<Mutex<State>>,
    waited: WaitingRange,
    marked: AtomicBool,
}

impl BlockedRead {
    pub(super) fn record(&self) {
        if self.marked.swap(true, Ordering::Relaxed) {
            return;
        }
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let Ok(mut state) = state.lock() else { return };
        let Some(page) = state.pages.get_mut(&self.waited.key) else {
            return;
        };
        if Arc::as_ptr(&page.identity) != self.waited.identity.as_ptr() {
            return;
        }
        // Retain bounded distinct complete requirements, not their union.
        // Adjacent counter reads can have different original producer cuts.
        if page.blocked.contains(&self.waited.range) {
            return;
        }
        let first = page.blocked.is_empty();
        if page.blocked.len() == BLOCKED_PER_PAGE {
            page.blocked.remove(0);
        }
        page.blocked.push(self.waited.range.clone());
        if first {
            state.blocked_pages += 1;
        }
    }
}

impl Demand {
    pub(super) fn remember(
        &self,
        page: u64,
        ranges: &[(u64, Range<u64>)],
        blocked: bool,
    ) -> Vec<BlockedRead> {
        let Ok(mut state) = self.0.lock() else {
            return Vec::new();
        };
        let mut declined = 0;
        for group in ranges.chunk_by(|a, b| a.0 == b.0) {
            let key = (group[0].0, page);
            let full = state.pages.len() == PAGES;
            let slot = match state.pages.entry(key) {
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) if !full => {
                    slot.insert(Box::default())
                }
                _ => {
                    declined += group.len();
                    continue;
                }
            };
            for (_, range) in group {
                slot.observed
                    .include((range.start - page) as usize, (range.end - page) as usize);
            }
        }
        let waited = ranges
            .iter()
            .filter(|_| blocked)
            .filter_map(|(serial, range)| {
                let key = (*serial, page);
                let slot = state.pages.get(&key)?;
                Some(WaitingRange {
                    key,
                    identity: Arc::downgrade(&slot.identity),
                    range: (range.start - page) as usize..(range.end - page) as usize,
                })
            })
            .collect::<Vec<_>>();
        let retained_pages = state.pages.len();
        drop(state);
        if !ranges.is_empty() && platform::frame_trace::event_enabled("nvn_fault_release_demand") {
            platform::frame_trace::event(
                "nvn_fault_release_demand",
                format_args!(
                    "page={page} ranges={} declined={declined} retained_pages={retained_pages}",
                    ranges.len(),
                ),
            );
        }
        waited
            .into_iter()
            .map(|waited| BlockedRead {
                state: Arc::downgrade(&self.0),
                waited,
                marked: AtomicBool::new(false),
            })
            .collect()
    }

    pub(super) fn retire(&mut self, serial: u64) {
        let Ok(mut state) = self.0.lock() else { return };
        let mut blocked = 0;
        state.pages.retain(|&(pool, _), page| {
            let keep = pool != serial;
            blocked += usize::from(!keep && !page.blocked.is_empty());
            keep
        });
        state.blocked_pages -= blocked;
    }

    /// Lend only a complete prior publication requirement that this current
    /// retained Plan can write. Never split it at individual report destinations.
    pub(super) fn blocked_destinations<'a>(
        &self,
        writes: impl Iterator<Item = (&'a Arc<Pool>, &'a Range<u64>)>,
    ) -> Vec<nvn::PhysicalSlice> {
        let mut selected = Vec::new();
        let Ok(state) = self.0.lock() else {
            return selected;
        };
        if state.blocked_pages == 0 {
            return selected;
        }
        'writes: for (pool, write) in writes {
            if !pool.direct_publication(true) {
                continue;
            }
            for ((_, page), demand) in state
                .pages
                .range((pool.serial, page_of(write.start))..(pool.serial, write.end))
            {
                for blocked in &demand.blocked {
                    let range = page + blocked.start as u64..page + blocked.end as u64;
                    if write.start <= range.start
                        && range.end <= write.end
                        && !push(&mut selected, pool, range)
                    {
                        break 'writes;
                    }
                }
            }
        }
        selected
    }

    pub(super) fn destinations(
        &self,
        writes: &residency::Intervals<Backing>,
    ) -> (Vec<nvn::PhysicalSlice>, usize) {
        // Keep each exact blocked requirement in the producer nomination set,
        // even when the ordinary observed-byte runs coalesce adjacent reads.
        // Their release scopes are real and may safely overlap. The tail
        // release still covers all nominated bytes.
        let rows = || writes.ranges().map(|(range, Backing(pool))| (pool, range));
        let mut selected = self.blocked_destinations(rows());
        let blocked = selected.len();
        let Ok(state) = self.0.lock() else {
            return (selected, blocked);
        };
        if state.pages.is_empty() {
            return (selected, blocked);
        }
        'writes: for (pool, write) in rows() {
            if !pool.direct_publication(true) {
                continue;
            }
            let mut pending: Option<Range<u64>> = None;
            let pages = state
                .pages
                .range((pool.serial, page_of(write.start))..(pool.serial, write.end));
            for ((_, page), demand) in pages {
                let lo = write.start.saturating_sub(*page) as usize;
                let hi = (write.end - page).min(memory::PAGE_SIZE) as usize;
                for part in demand.observed.runs(lo, hi) {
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
        (selected, blocked)
    }
}

fn push(selected: &mut Vec<nvn::PhysicalSlice>, pool: &Pool, range: Range<u64>) -> bool {
    let Ok(span) = pool.cpu_slice(range.start, range.end - range.start) else {
        return true;
    };
    if selected
        .iter()
        .any(|old| old.address() == span.address() && old.size() == span.size())
    {
        return true;
    }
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
