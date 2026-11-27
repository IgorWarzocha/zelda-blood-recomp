//! Exact page ownership as disjoint generation runs.
use std::{
    collections::{BTreeMap, btree_map},
    ops::Bound::{Excluded, Unbounded},
};

#[derive(Clone, Copy)]
struct Run {
    start: u64,
    generation: u64,
}

#[derive(Default)]
// Exclusive ends index disjoint runs. The first end past a query's start
// finds both a containing run and the first possible later intersection.
pub(in crate::host) struct GuardedPages(BTreeMap<u64, Run>);

impl GuardedPages {
    fn ending_after(&self, start: u64) -> btree_map::Range<'_, u64, Run> {
        self.0.range((Excluded(start), Unbounded))
    }

    pub(in crate::host) fn generation(&self, page: u64) -> Option<u64> {
        self.generation_run(page)
            .map(|(_, _, generation)| generation)
    }

    pub(in crate::host) fn generation_run(&self, page: u64) -> Option<(u64, u64, u64)> {
        self.ending_after(page)
            .next()
            .filter(|(_, run)| run.start <= page)
            .map(|(&end, run)| (run.start, end, run.generation))
    }

    pub(in crate::host) fn intersections(
        &self,
        start: u64,
        end: u64,
    ) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.ending_after(start)
            .take_while(move |(_, run)| start < end && run.start < end)
            .map(move |(&hi, run)| (run.start.max(start), hi.min(end)))
    }

    pub(in crate::host) fn overlaps(&self, start: u64, end: u64) -> bool {
        start < end
            && self
                .ending_after(start)
                .next()
                .is_some_and(|(_, run)| run.start < end)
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
        self.0.insert(end, Run { start, generation });
    }

    pub(in crate::host) fn remove(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        while let Some((&hi, &run)) = self.ending_after(start).next()
            && run.start < end
        {
            self.0.remove(&hi);
            if run.start < start {
                self.0.insert(start, run);
            }
            if hi > end {
                self.0.insert(hi, Run { start: end, ..run });
                break;
            }
        }
    }
}
