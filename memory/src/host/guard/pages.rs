//! Exact page ownership as disjoint generation runs.
use std::{
    collections::{BTreeMap, btree_map},
    iter::FusedIterator,
    ops::Bound::{Excluded, Unbounded},
};

const FLAT_LIMIT: usize = 512;

#[derive(Clone, Copy)]
pub(in crate::host) struct Run {
    start: u64,
    generation: u64,
}

enum Backing {
    Flat(Vec<(u64, Run)>),
    Tree(BTreeMap<u64, Run>),
}

impl Default for Backing {
    fn default() -> Self {
        Self::Flat(Vec::new())
    }
}

// Exclusive ends index disjoint runs. A sorted L1-hot Vec handles normal guard
// working sets with a fast min/max envelope, promoting only past `FLAT_LIMIT`.
pub(in crate::host) struct GuardedPages {
    backing: Backing,
    min: u64,
    max: u64,
}

impl Default for GuardedPages {
    fn default() -> Self {
        Self {
            backing: Backing::default(),
            min: u64::MAX,
            max: 0,
        }
    }
}

pub(in crate::host) enum Intersections<'a> {
    Empty,
    Flat {
        slice: &'a [(u64, Run)],
        start: u64,
        end: u64,
    },
    Tree {
        iter: btree_map::Range<'a, u64, Run>,
        start: u64,
        end: u64,
    },
}

impl Iterator for Intersections<'_> {
    type Item = (u64, u64);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::Flat { slice, start, end } => {
                let ((hi, run), rest) = slice.split_first()?;
                if run.start >= *end {
                    *slice = &[];
                    return None;
                }
                *slice = rest;
                Some((run.start.max(*start), (*hi).min(*end)))
            }
            Self::Tree { iter, start, end } => {
                let (&hi, run) = iter.next()?;
                if run.start >= *end {
                    return None;
                }
                Some((run.start.max(*start), hi.min(*end)))
            }
        }
    }
}

impl FusedIterator for Intersections<'_> {}

impl GuardedPages {
    #[inline]
    pub(in crate::host) fn bounds(&self) -> (u64, u64) {
        (self.min, self.max)
    }

    pub(in crate::host) fn copy_coalesced_runs(&self, out: &mut Vec<(u64, u64)>) -> [u64; 4] {
        out.clear();
        let mut buckets = [0u64; 4];
        let mut push = |start: u64, end: u64| {
            if start >= end {
                return;
            }
            if let Some(last) = out.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
            } else {
                out.push((start, end));
            }
            let first = start >> 16;
            let last = (end - 1) >> 16;
            if last - first >= 255 {
                buckets = [u64::MAX; 4];
            } else {
                for b in first..=last {
                    let idx = (b & 255) as usize;
                    buckets[idx >> 6] |= 1u64 << (idx & 63);
                }
            }
        };
        match &self.backing {
            Backing::Flat(v) => {
                for &(hi, run) in v {
                    push(run.start, hi);
                }
            }
            Backing::Tree(m) => {
                for (&hi, &run) in m {
                    push(run.start, hi);
                }
            }
        }
        buckets
    }

    #[inline]
    fn outside(&self, start: u64, end: u64) -> bool {
        start >= end || end <= self.min || start >= self.max
    }

    fn refresh_bounds(&mut self) {
        let bounds = match &self.backing {
            Backing::Flat(v) => v
                .first()
                .map(|(_, r)| (r.start, v.last().unwrap().0)),
            Backing::Tree(m) => m
                .first_key_value()
                .map(|(_, r)| (r.start, *m.last_key_value().unwrap().0)),
        };
        match bounds {
            Some((min, max)) => {
                self.min = min;
                self.max = max;
            }
            None => {
                self.min = u64::MAX;
                self.max = 0;
            }
        }
    }

    pub(in crate::host) fn generation(&self, page: u64) -> Option<u64> {
        self.generation_run(page)
            .map(|(_, _, generation)| generation)
    }

    pub(in crate::host) fn generation_run(&self, page: u64) -> Option<(u64, u64, u64)> {
        if page < self.min || page >= self.max {
            return None;
        }
        match &self.backing {
            Backing::Flat(v) => {
                let idx = v.partition_point(|&(hi, _)| hi <= page);
                v.get(idx)
                    .filter(|(_, run)| run.start <= page)
                    .map(|&(hi, run)| (run.start, hi, run.generation))
            }
            Backing::Tree(m) => m
                .range((Excluded(page), Unbounded))
                .next()
                .filter(|(_, run)| run.start <= page)
                .map(|(&end, run)| (run.start, end, run.generation)),
        }
    }

    pub(in crate::host) fn intersections(&self, start: u64, end: u64) -> Intersections<'_> {
        if self.outside(start, end) {
            return Intersections::Empty;
        }
        match &self.backing {
            Backing::Flat(v) => {
                let lo = v.partition_point(|&(hi, _)| hi <= start);
                Intersections::Flat {
                    slice: &v[lo..],
                    start,
                    end,
                }
            }
            Backing::Tree(m) => Intersections::Tree {
                iter: m.range((Excluded(start), Unbounded)),
                start,
                end,
            },
        }
    }

    #[inline]
    pub(in crate::host) fn overlaps(&self, start: u64, end: u64) -> bool {
        if self.outside(start, end) {
            return false;
        }
        match &self.backing {
            Backing::Flat(v) => {
                let idx = v.partition_point(|&(hi, _)| hi <= start);
                v.get(idx).is_some_and(|(_, run)| run.start < end)
            }
            Backing::Tree(m) => m
                .range((Excluded(start), Unbounded))
                .next()
                .is_some_and(|(_, run)| run.start < end),
        }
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
        if start >= end {
            return;
        }
        self.remove(start, end);
        match &mut self.backing {
            Backing::Flat(v) => {
                let idx = v.partition_point(|&(hi, _)| hi < start);
                v.insert(idx, (end, Run { start, generation }));
                if v.len() > FLAT_LIMIT {
                    let map: BTreeMap<u64, Run> = std::mem::take(v).into_iter().collect();
                    self.backing = Backing::Tree(map);
                }
            }
            Backing::Tree(m) => {
                m.insert(end, Run { start, generation });
            }
        }
        self.refresh_bounds();
    }

    pub(in crate::host) fn remove(&mut self, start: u64, end: u64) {
        if self.outside(start, end) {
            return;
        }
        match &mut self.backing {
            Backing::Flat(v) => {
                let mut lo = v.partition_point(|&(hi, _)| hi <= start);
                let mut hi_idx = lo + v[lo..].partition_point(|(_, r)| r.start < end);
                if lo == hi_idx {
                    return;
                }
                if lo + 1 == hi_idx && v[lo].1.start < start && v[lo].0 > end {
                    let orig_hi = v[lo].0;
                    let generation = v[lo].1.generation;
                    v[lo].0 = start;
                    v.insert(
                        lo + 1,
                        (
                            orig_hi,
                            Run {
                                start: end,
                                generation,
                            },
                        ),
                    );
                } else {
                    if v[lo].1.start < start {
                        v[lo].0 = start;
                        lo += 1;
                    }
                    if lo < hi_idx && v[hi_idx - 1].0 > end {
                        v[hi_idx - 1].1.start = end;
                        hi_idx -= 1;
                    }
                    if lo < hi_idx {
                        v.drain(lo..hi_idx);
                    }
                }
            }
            Backing::Tree(m) => {
                while let Some((&hi, &run)) = m.range((Excluded(start), Unbounded)).next()
                    && run.start < end
                {
                    m.remove(&hi);
                    if run.start < start {
                        m.insert(start, run);
                    }
                    if hi > end {
                        m.insert(hi, Run { start: end, ..run });
                        break;
                    }
                }
                if m.is_empty() {
                    self.backing = Backing::Flat(Vec::new());
                }
            }
        }
        self.refresh_bounds();
    }
}
