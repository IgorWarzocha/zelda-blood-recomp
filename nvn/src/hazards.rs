//! Exact byte unions for guest footprints and physical synchronization.
pub(crate) mod access;
mod buffers;
mod scope;
pub(crate) use access::{Scope, Use, UseRef};
pub(crate) use buffers::Hazards;
pub(crate) use scope::BufferScope;

#[derive(Default)]
pub(crate) struct Ranges(Vec<(u64, u64)>);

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

    #[inline]
    pub(crate) fn overlaps(&self, a: u64, b: u64) -> bool {
        if a >= b || self.0.is_empty() {
            return false;
        }
        let idx = self.0.partition_point(|&(_, end)| end <= a);
        self.0.get(idx).is_some_and(|&(start, _)| start < b)
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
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

    pub(crate) fn ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.iter().map(|&(start, end)| start..end)
    }

    pub(crate) fn bounds(&self) -> Option<std::ops::Range<u64>> {
        let &(start, _) = self.0.first()?;
        let &(_, end) = self.0.last()?;
        Some(start..end)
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
