//! Exact byte unions for guest footprints and physical synchronization.
pub(crate) mod access {
    //! Original physical buffer consumers retain their exact spans and scopes.
    use crate::allocation::Span;
    use ash::vk;
    use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

    #[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub(crate) struct Scope {
        pub(crate) stages: P,
        pub(crate) access: A,
        pub(crate) write: bool,
    }

    impl Scope {
        pub(crate) fn new(stages: P, access: A, write: bool) -> Self {
            Self {
                stages,
                access,
                write,
            }
        }
    }

    #[derive(Clone)]
    pub(crate) struct Use {
        pub(crate) span: Span,
        pub(crate) scope: Scope,
    }
}
mod buffers;
pub(crate) use access::{Scope, Use};
pub(crate) use buffers::Hazards;

#[derive(Default)]
pub(crate) struct Ranges(smallvec::SmallVec<[(u64, u64); 8]>);

impl Ranges {
    /// Linear O(N + M) gap emission for already-sorted, non-overlapping `(start, end)` ranges.
    #[inline]
    pub(crate) fn ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.iter().map(|&(start, end)| start..end)
    }

    #[inline]
    pub(crate) fn overlaps(&self, a: u64, b: u64) -> bool {
        let ranges = self.0.as_slice();
        let Some(&(lo, _)) = ranges.first() else {
            return false;
        };
        if a >= b || b <= lo || a >= ranges.last().unwrap().1 {
            return false;
        }
        let first = ranges.partition_point(|&(_, end)| end <= a);
        ranges[first].0 < b
    }

    #[inline]
    pub fn insert(&mut self, mut a: u64, mut b: u64) {
        if a >= b {
            return;
        }
        if let Some(last) = self.0.last_mut() {
            if a > last.1 {
                self.0.push((a, b));
                return;
            }
            if a >= last.0 {
                if b > last.1 {
                    last.1 = b;
                }
                return;
            }
        }
        let idx = self.0.partition_point(|&(_, end)| end < a);
        if idx < self.0.len() && self.0[idx].0 <= b {
            if self.0[idx].0 <= a && self.0[idx].1 >= b {
                return;
            }
            a = a.min(self.0[idx].0);
            b = b.max(self.0[idx].1);
            let mut end = idx + 1;
            while end < self.0.len() && self.0[end].0 <= b {
                b = b.max(self.0[end].1);
                end += 1;
            }
            self.0[idx] = (a, b);
            if end > idx + 1 {
                self.0.drain(idx + 1..end);
            }
        } else {
            self.0.insert(idx, (a, b));
        }
    }

    pub fn into_iter(self) -> impl Iterator<Item = (u64, u64)> {
        self.0.into_iter()
    }
}
