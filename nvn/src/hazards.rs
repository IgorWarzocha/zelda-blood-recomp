//! Exact byte unions for guest footprints and physical synchronization.
use std::collections::BTreeMap;
pub(crate) mod access;
mod buffers;
mod scope;
pub(crate) use access::{Scope, Use, UseRef};
pub(crate) use buffers::Hazards;
pub(crate) use scope::BufferScope;
#[derive(Default)]
pub(crate) struct Ranges(BTreeMap<u64, u64>);
impl Ranges {
    pub(crate) fn gaps(&self, mut a: u64, b: u64, mut missing: impl FnMut(u64, u64)) {
        if let Some((_, &end)) = self.0.range(..=a).next_back() {
            a = a.max(end)
        }
        if a >= b {
            return;
        }
        for (&l, &r) in self.0.range(a..b) {
            if a < l {
                missing(a, l)
            }
            a = r;
        }
        if a < b {
            missing(a, b)
        }
    }
    pub(crate) fn overlaps(&self, a: u64, b: u64) -> bool {
        self.0
            .range(..b)
            .next_back()
            .is_some_and(|(_, end)| *end > a)
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn covers(&self, a: u64, b: u64) -> bool {
        self.0
            .range(..=a)
            .next_back()
            .is_some_and(|(_, end)| *end >= b)
    }

    pub(crate) fn ranges(&self) -> impl Iterator<Item = std::ops::Range<u64>> + '_ {
        self.0.iter().map(|(&start, &end)| start..end)
    }

    pub(crate) fn bounds(&self) -> Option<std::ops::Range<u64>> {
        let (&start, _) = self.0.first_key_value()?;
        let (_, &end) = self.0.last_key_value()?;
        Some(start..end)
    }

    pub(crate) fn intersections(&self, a: u64, b: u64, mut visit: impl FnMut(u64, u64)) {
        if a >= b {
            return;
        }
        let first = self
            .0
            .range(..=a)
            .next_back()
            .filter(|(_, end)| **end > a)
            .map_or(a, |(&start, _)| start);
        for (&start, &end) in self.0.range(first..b) {
            visit(start.max(a), end.min(b));
        }
    }

    pub(crate) fn remove(&mut self, a: u64, b: u64) {
        if a >= b {
            return;
        }
        if let Some((&start, &end)) = self.0.range(..=a).next_back()
            && end > a
        {
            self.0.remove(&start);
            if start < a {
                self.0.insert(start, a);
            }
            if end > b {
                self.0.insert(b, end);
                return;
            }
        }
        while let Some((&start, &end)) = self.0.range(a..b).next() {
            self.0.remove(&start);
            if end > b {
                self.0.insert(b, end);
                break;
            }
        }
    }

    pub fn insert(&mut self, mut a: u64, mut b: u64) {
        if let Some((&base, &end)) = self.0.range(..=a).next_back()
            && end >= a
        {
            if end >= b {
                return;
            }
            a = base;
            self.0.remove(&base);
        }
        while let Some((&base, &end)) = self.0.range(a..=b).next() {
            b = b.max(end);
            self.0.remove(&base);
        }
        self.0.insert(a, b);
    }
    pub fn into_iter(self) -> impl Iterator<Item = (u64, u64)> {
        self.0.into_iter()
    }
}
