//! Exact page ownership as disjoint generation runs.
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
struct Run {
    end: u64,
    generation: u64,
}

#[derive(Default)]
pub(in crate::host) struct GuardedPages(BTreeMap<u64, Run>);

impl GuardedPages {
    pub(in crate::host) fn generation(&self, page: u64) -> Option<u64> {
        self.generation_run(page)
            .map(|(_, _, generation)| generation)
    }

    pub(in crate::host) fn generation_run(&self, page: u64) -> Option<(u64, u64, u64)> {
        self.0
            .range(..=page)
            .next_back()
            .filter(|(_, run)| page < run.end)
            .map(|(&start, run)| (start, run.end, run.generation))
    }

    fn overlap_start(&self, start: u64) -> u64 {
        self.0
            .range(..=start)
            .next_back()
            .filter(|(_, run)| start < run.end)
            .map_or(start, |(&lo, _)| lo)
    }

    pub(in crate::host) fn intersections(
        &self,
        start: u64,
        end: u64,
    ) -> impl Iterator<Item = (u64, u64)> + '_ {
        let first = if start < end {
            self.overlap_start(start)
        } else {
            end
        };
        self.0
            .range(first..end)
            .map(move |(&lo, run)| (lo.max(start), run.end.min(end)))
    }

    pub(in crate::host) fn overlaps(&self, start: u64, end: u64) -> bool {
        // Disjoint runs have increasing ends. The last start before `end`
        // either intersects this range or proves every earlier run ends before it.
        start < end
            && self
                .0
                .range(..end)
                .next_back()
                .is_some_and(|(_, run)| start < run.end)
    }

    pub(in crate::host) fn gaps(
        &self,
        start: u64,
        end: u64,
    ) -> impl Iterator<Item = (u64, u64)> + '_ {
        let mut at = start;
        self.intersections(start, end)
            .chain(std::iter::once((end, end)))
            .filter_map(move |(lo, hi)| {
                let gap = (at < lo).then_some((at, lo));
                at = hi;
                gap
            })
    }

    /// Overwrite every covered page, retaining the original generations on
    /// either side. A later page fault can split this run without admitting
    /// any adjacent page or changing its producer's generation.
    pub(in crate::host) fn assign(&mut self, start: u64, end: u64, generation: u64) {
        self.remove(start, end);
        self.0.insert(start, Run { end, generation });
    }

    pub(in crate::host) fn remove(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        if let Some((&lo, &run)) = self.0.range(..start).next_back()
            && run.end > start
        {
            self.0.insert(lo, Run { end: start, ..run });
            if run.end > end {
                self.0.insert(end, run);
                return;
            }
        }
        while let Some((&lo, &run)) = self.0.range(start..end).next() {
            self.0.remove(&lo);
            if run.end > end {
                self.0.insert(end, run);
                break;
            }
        }
    }
}
