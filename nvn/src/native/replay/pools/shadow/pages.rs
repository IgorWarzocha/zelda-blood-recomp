//! Page-state geometry accelerates prologues without replacing original proofs.
use super::{Range, Shadow, State, coverage::Ranges, publication::uncovered, union};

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

    pub(super) fn iter_pages<'a>(
        &'a self,
        runs: &'a [Range<usize>],
    ) -> impl Iterator<Item = Range<usize>> + 'a {
        runs.iter().flat_map(move |run| {
            let mut at = run.start;
            std::iter::from_fn(move || {
                if at >= run.end {
                    return None;
                }
                let end = self.page_end(at);
                let page = at..end;
                at = end;
                Some(page)
            })
        })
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
        let mut touched_pages = Ranges::default();
        // Recording already coalesced the exact touched bytes in order.
        for range in touched {
            touched_pages.insert(self.page_envelope(&range));
        }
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
            touched_pages
                .as_slice()
                .iter()
                .flat_map(|range| state.page_index.complete.gaps(range.clone())),
        );
        union(&mut needed);
        let pages = needed
            .iter()
            .flat_map(|range| touched_pages.intersections(range))
            .collect();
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
                skipped_owned += touched_pages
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
