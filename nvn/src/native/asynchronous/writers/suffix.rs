//! Shared geometry of a replay plan. A byte belongs to a suffix precisely
//! when its last declaring interval is still at or beyond the cursor cut.
//! This index carries neither an epoch nor live admission.
use std::collections::BinaryHeap;
use std::sync::Arc;

type Range = (u64, u64);

#[derive(Clone)]
pub(in crate::native::asynchronous) struct WriteSuffix {
    index: Arc<WriteIndex>,
    offset: usize,
    extent: Range,
}

impl WriteSuffix {
    pub(super) fn extent(&self) -> Range {
        self.extent
    }

    pub(super) fn index(&self) -> &Arc<WriteIndex> {
        &self.index
    }

    pub(super) fn offset(&self) -> usize {
        self.offset
    }

    pub(super) fn overlaps(&self, (lo, hi): Range) -> bool {
        let lo = lo.max(self.extent.0);
        let hi = hi.min(self.extent.1);
        lo < hi && self.index.witness((lo, hi), self.offset + 1) > self.offset
    }
}

struct Run {
    start: u64,
    end: u64,
    // One plus the original range offset; zero is the max tree's identity.
    witness: usize,
}

pub(in crate::native::asynchronous) struct WriteIndex {
    runs: Box<[Run]>,
    maxima: Box<[usize]>,
}

impl WriteIndex {
    pub(in crate::native::asynchronous) fn build(ranges: &[Range]) -> Arc<Self> {
        let mut starts: Vec<_> = ranges
            .iter()
            .enumerate()
            .filter(|&(_, &(lo, hi))| lo < hi)
            .map(|(i, &(lo, hi))| (lo, hi, i + 1))
            .collect();
        starts.sort_unstable_by_key(|&(lo, _, _)| lo);
        let mut starts = starts.into_iter().peekable();
        let mut active = BinaryHeap::<(usize, u64)>::new();
        let mut runs: Vec<Run> = Vec::new();
        let mut at = starts.peek().map_or(0, |&(lo, _, _)| lo);
        loop {
            while let Some((_, hi, witness)) = starts.next_if(|&(lo, _, _)| lo == at) {
                active.push((witness, hi));
            }
            while active.peek().is_some_and(|&(_, end)| end <= at) {
                active.pop();
            }
            let next_start = starts.peek().map(|&(lo, _, _)| lo);
            if let Some(&(witness, end)) = active.peek() {
                let next = next_start.map_or(end, |lo| lo.min(end));
                if let Some(last) = runs
                    .last_mut()
                    .filter(|last| last.end == at && last.witness == witness)
                {
                    last.end = next;
                } else {
                    runs.push(Run {
                        start: at,
                        end: next,
                        witness,
                    });
                }
                at = next;
            } else if let Some(next) = next_start {
                at = next;
            } else {
                break;
            }
        }
        // Iterative range-max tree over disjoint runs. Linear space, with
        // no cloned union per cursor and no expansion of address-space holes.
        let n = runs.len();
        let mut maxima = vec![0; 2 * n];
        for (leaf, run) in maxima[n..].iter_mut().zip(&runs) {
            *leaf = run.witness;
        }
        for i in (1..n).rev() {
            maxima[i] = maxima[2 * i].max(maxima[2 * i + 1]);
        }
        Arc::new(Self {
            runs: runs.into_boxed_slice(),
            maxima: maxima.into_boxed_slice(),
        })
    }

    pub(in crate::native::asynchronous) fn suffix(
        self: &Arc<Self>,
        offset: usize,
        extent: Range,
    ) -> WriteSuffix {
        WriteSuffix {
            index: self.clone(),
            offset,
            extent,
        }
    }

    pub(in crate::native::asynchronous) fn run_count(&self) -> usize {
        self.runs.len()
    }

    pub(super) fn latest_witness(&self, (lo, hi): Range) -> usize {
        if self.runs.first().is_none_or(|run| hi <= run.start)
            || self.runs.last().is_none_or(|run| lo >= run.end)
        {
            return 0;
        }
        self.witness((lo, hi), usize::MAX)
    }

    fn witness(&self, (lo, hi): Range, stop_at: usize) -> usize {
        let first = self.runs.partition_point(|r| r.end <= lo);
        let Some(run) = self.runs.get(first).filter(|r| r.start < hi) else {
            return 0;
        };
        let mut witness = run.witness;
        if witness >= stop_at || run.end >= hi {
            return witness;
        }
        let end = first + 1 + self.runs[first + 1..].partition_point(|r| r.start < hi);
        let mut left = self.runs.len() + first + 1;
        let mut right = self.runs.len() + end;
        while left < right {
            if left & 1 != 0 {
                witness = witness.max(self.maxima[left]);
                left += 1;
            }
            if right & 1 != 0 {
                right -= 1;
                witness = witness.max(self.maxima[right]);
            }
            if witness >= stop_at {
                break;
            }
            left /= 2;
            right /= 2;
        }
        witness
    }
}
