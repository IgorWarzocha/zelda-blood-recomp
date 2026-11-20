//! Exact byte intervals since the previous transfer dependency.
use crate::allocation::Span;
use ash::vk;
use std::collections::{BTreeMap, HashMap};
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
#[derive(Default)]
pub(crate) struct Hazards(HashMap<vk::Buffer, (Ranges, Ranges)>);
impl Hazards {
    pub fn conflicts(&self, s: &Span, write: bool) -> bool {
        self.0.get(&s.buffer.handle).is_some_and(|(r, w)| {
            w.overlaps(s.offset, s.offset + s.len)
                || write && r.overlaps(s.offset, s.offset + s.len)
        })
    }
    pub fn record(&mut self, s: &Span, write: bool) {
        let (r, w) = self.0.entry(s.buffer.handle).or_default();
        (if write { w } else { r }).insert(s.offset, s.offset + s.len);
    }
    pub fn clear(&mut self) {
        self.0.clear()
    }
}
