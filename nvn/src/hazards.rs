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

        pub(crate) fn join(&mut self, other: Self) {
            self.stages |= other.stages;
            self.access |= other.access;
            self.write |= other.write;
        }
    }

    #[derive(Clone)]
    pub(crate) struct Use {
        pub(crate) span: Span,
        pub(crate) scope: Scope,
    }

    pub(crate) fn barrier(
        handle: vk::Buffer,
        a: u64,
        b: u64,
        src: Scope,
        dst: Scope,
    ) -> vk::BufferMemoryBarrier2<'static> {
        vk::BufferMemoryBarrier2::default()
            .buffer(handle)
            .offset(a)
            .size(b - a)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .src_stage_mask(src.stages)
            .src_access_mask(src.access)
            .dst_stage_mask(dst.stages)
            .dst_access_mask(dst.access)
    }
}
mod buffers;
pub(crate) use access::{Scope, Use};
pub(crate) use buffers::Hazards;

#[derive(Default)]
pub(crate) struct Ranges(smallvec::SmallVec<[(u64, u64); 8]>);

impl Ranges {
    #[inline]
    pub(crate) fn gaps(&self, mut a: u64, b: u64, mut missing: impl FnMut(u64, u64)) {
        if a >= b {
            return;
        }
        if self.0.is_empty() {
            missing(a, b);
            return;
        }
        let mut idx = self.0.partition_point(|&(_, end)| end <= a);
        while idx < self.0.len() {
            let (l, r) = self.0[idx];
            if l >= b {
                break;
            }
            if a < l {
                missing(a, l);
            }
            if r >= b {
                return;
            }
            a = r;
            idx += 1;
        }
        if a < b {
            missing(a, b);
        }
    }

    /// Linear O(N + M) gap emission for already-sorted, non-overlapping `(start, end)` ranges.
    #[inline]
    pub(crate) fn ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.iter().map(|&(start, end)| start..end)
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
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
    pub(crate) fn covers(&self, a: u64, b: u64) -> bool {
        if a >= b {
            return true;
        }
        let idx = self.0.partition_point(|&(_, end)| end <= a);
        self.0
            .get(idx)
            .is_some_and(|&(start, end)| start <= a && end >= b)
    }

    #[inline]
    pub(crate) fn intersections(&self, a: u64, b: u64, mut visit: impl FnMut(u64, u64)) {
        if a >= b || self.0.is_empty() {
            return;
        }
        let mut idx = self.0.partition_point(|&(_, end)| end <= a);
        while idx < self.0.len() {
            let (start, end) = self.0[idx];
            if start >= b {
                break;
            }
            visit(start.max(a), end.min(b));
            idx += 1;
        }
    }

    pub(crate) fn remove(&mut self, a: u64, b: u64) {
        if a >= b || self.0.is_empty() {
            return;
        }
        let first = self.0.partition_point(|&(_, end)| end <= a);
        if first >= self.0.len() || self.0[first].0 >= b {
            return;
        }
        let (s0, e0) = self.0[first];
        if s0 < a && e0 > b {
            self.0[first] = (s0, a);
            self.0.insert(first + 1, (b, e0));
            return;
        }
        let mut erase_start = first;
        if s0 < a {
            self.0[first].1 = a;
            erase_start += 1;
        }
        let mut erase_end = erase_start;
        while erase_end < self.0.len() && self.0[erase_end].1 <= b {
            erase_end += 1;
        }
        if erase_end < self.0.len() && self.0[erase_end].0 < b {
            self.0[erase_end].0 = b;
        }
        if erase_start < erase_end {
            self.0.drain(erase_start..erase_end);
        }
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
