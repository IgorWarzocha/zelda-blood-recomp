//! Page-state geometry accelerates prologues without replacing original proofs.
use super::{Range, Shadow, State, publication::uncovered, union};

#[derive(Default)]
pub(super) struct Ranges(Vec<Range<usize>>);

impl Ranges {
    pub(super) fn covers(&self, range: &Range<usize>) -> bool {
        let at = self.0.partition_point(|old| old.end <= range.start);
        range.is_empty()
            || self
                .0
                .get(at)
                .is_some_and(|old| old.start <= range.start && old.end >= range.end)
    }

    pub(super) fn insert(&mut self, mut range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let first = self.0.partition_point(|old| old.end < range.start);
        if self
            .0
            .get(first)
            .is_some_and(|old| old.start <= range.start && range.end <= old.end)
        {
            return;
        }
        let mut end = first;
        while let Some(old) = self.0.get(end).filter(|old| old.start <= range.end) {
            range.start = range.start.min(old.start);
            range.end = range.end.max(old.end);
            end += 1;
        }
        self.0.splice(first..end, [range]);
    }

    pub(super) fn remove(&mut self, range: &Range<usize>) {
        if range.is_empty() {
            return;
        }
        let first = self.0.partition_point(|old| old.end <= range.start);
        let end = self.0.partition_point(|old| old.start < range.end);
        if first >= end {
            return;
        }
        let mut keep = Vec::with_capacity(2);
        if self.0[first].start < range.start {
            keep.push(self.0[first].start..range.start);
        }
        if range.end < self.0[end - 1].end {
            keep.push(range.end..self.0[end - 1].end);
        }
        self.0.splice(first..end, keep);
    }

    pub(super) fn gaps(&self, range: Range<usize>) -> Vec<Range<usize>> {
        uncovered(range, &self.0).collect()
    }

    pub(super) fn intersections(&self, range: &Range<usize>) -> Vec<Range<usize>> {
        let first = self.0.partition_point(|old| old.end <= range.start);
        self.0[first..]
            .iter()
            .take_while(|old| old.start < range.end)
            .map(|old| old.start.max(range.start)..old.end.min(range.end))
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Index {
    // All entries cover complete canonical pages. Insertion, proof assignment,
    // proof invalidation and reclamation update these with the actual records.
    // Seals, transfers and writer retirement still consult the writer ledger.
    pub complete: Ranges,
    pub ownership: Ranges,
    pub observed: Ranges,
}

impl Index {
    pub(super) fn observation(&mut self, range: Range<usize>, present: bool) {
        if present {
            self.observed.insert(range);
        } else {
            self.observed.remove(&range);
        }
    }

    pub(super) fn remove(&mut self, range: &Range<usize>) {
        self.complete.remove(range);
        self.ownership.remove(range);
        self.observed.remove(range);
    }
}

pub(super) struct Plan {
    pub reads: Vec<Range<usize>>,
    pub ownership: Vec<Range<usize>>,
    pub skipped_owned: usize,
}

impl Shadow {
    fn page_end(&self, offset: usize) -> usize {
        let page = ::memory::PAGE_SIZE as usize;
        let base = self.span.cpu_address.unwrap_or(0) as usize;
        (offset + page - (base + offset) % page).min(self.span.size as usize)
    }

    pub(super) fn page_envelope(&self, range: &Range<usize>) -> Range<usize> {
        self.page_start(range.start)..self.page_end(range.end - 1)
    }

    fn page_envelopes(&self, ranges: impl IntoIterator<Item = Range<usize>>) -> Vec<Range<usize>> {
        let mut pages: Vec<_> = ranges
            .into_iter()
            .filter(|range| !range.is_empty())
            .map(|range| self.page_envelope(&range))
            .collect();
        union(&mut pages);
        pages
    }

    pub(super) fn input_pages(
        &self,
        state: &State,
        touched: Vec<Range<usize>>,
        reads: Vec<Range<usize>>,
        owned: &[Range<usize>],
    ) -> Plan {
        let touched = Ranges(self.page_envelopes(touched));
        // Ownership is page-wide but the original stamps stay in each Baseline.
        // Select only missing stamps; existing ones are never reobserved here.
        let ownership: Vec<_> = self
            .page_envelopes(
                state
                    .writers
                    .iter()
                    .filter(|w| !w.submitted)
                    .map(|w| w.range.clone()),
            )
            .into_iter()
            .flat_map(|range| state.page_index.ownership.gaps(range))
            .collect();
        let mut needed =
            self.page_envelopes(reads.into_iter().flat_map(|range| uncovered(range, owned)));
        // Missing baselines need initialization even when every input byte will
        // be overwritten. Covered pages do not need individual enumeration.
        needed.extend(ownership.iter().cloned());
        needed.extend(
            touched
                .0
                .iter()
                .flat_map(|range| state.page_index.complete.gaps(range.clone())),
        );
        union(&mut needed);
        let mut pages = Vec::new();
        for range in needed {
            for part in touched.intersections(&range) {
                let mut at = part.start;
                while at < part.end {
                    let end = self.page_end(at);
                    pages.push(at..end);
                    at = end;
                }
            }
        }
        let mut skipped_owned = 0;
        for range in owned.iter().filter(|range| !range.is_empty()) {
            let start = if self.page_start(range.start) == range.start {
                range.start
            } else {
                self.page_end(range.start)
            };
            let end = if range.end == self.span.size as usize {
                range.end
            } else {
                self.page_start(range.end)
            };
            if start >= end {
                continue;
            }
            for part in state.page_index.ownership.intersections(&(start..end)) {
                skipped_owned += touched
                    .intersections(&part)
                    .iter()
                    .map(Range::len)
                    .sum::<usize>();
            }
        }
        Plan {
            reads: pages,
            ownership,
            skipped_owned,
        }
    }

    pub(super) fn invalidate_page_observations(&self, state: &mut State, ranges: &[Range<usize>]) {
        for range in self.page_envelopes(ranges.iter().cloned()) {
            // Pages whose proof was already invalidated need no further visit.
            // This does not release their independent frozen writer proofs.
            for part in state.page_index.observed.intersections(&range) {
                for (_, baseline) in state.pages.range_mut(part.clone()) {
                    baseline.proof = None;
                }
            }
            state.page_index.observed.remove(&range);
        }
    }
}
