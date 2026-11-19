//! Disjoint authority intervals; the overlay contains only this queue cut.
use std::{collections::BTreeMap, ops::Range};

pub(super) struct Intervals<T>(BTreeMap<u64, (u64, T)>);

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    pub fn overlaps(&self, range: Range<u64>) -> impl Iterator<Item = (Range<u64>, &T)> {
        let start = self
            .0
            .range(..range.start)
            .next_back()
            .filter(|(_, (end, _))| *end > range.start)
            .map_or(range.start, |(&start, _)| start);
        self.0
            .range(start..range.end)
            .map(move |(&start, (end, value))| {
                (start.max(range.start)..(*end).min(range.end), value)
            })
    }

    pub fn set(&mut self, range: Range<u64>, value: T) {
        if self
            .0
            .range(..=range.start)
            .next_back()
            .is_some_and(|(_, (end, old))| *end >= range.end && *old == value)
        {
            return;
        }
        self.remove(range.clone());
        let (mut start, mut end) = (range.start, range.end);
        if let Some((&key, (previous, old))) = self.0.range(..start).next_back()
            && *previous == start
            && old == &value
        {
            self.0.remove(&key);
            start = key;
        }
        if let Some(&(next, ref old)) = self.0.get(&end)
            && old == &value
        {
            self.0.remove(&end);
            end = next;
        }
        self.0.insert(start, (end, value));
    }

    pub fn remove(&mut self, range: Range<u64>) {
        let split = self
            .0
            .range(..range.start)
            .next_back()
            .and_then(|(&start, (end, value))| {
                (*end > range.start).then(|| (start, *end, value.clone()))
            });
        if let Some((start, end, value)) = split {
            self.0.insert(start, (range.start, value.clone()));
            if end > range.end {
                self.0.insert(range.end, (end, value));
                return;
            }
        }
        while let Some((&start, _)) = self.0.range(range.clone()).next() {
            let (end, value) = self.0.remove(&start).unwrap();
            if end > range.end {
                self.0.insert(range.end, (end, value));
                return;
            }
        }
    }

    pub fn commit(&mut self, overlay: Self) {
        for (start, (end, value)) in overlay.0 {
            self.set(start..end, value);
        }
    }

    pub fn visible(
        &self,
        overlay: &Self,
        range: Range<u64>,
        mut visit: impl FnMut(Range<u64>, &T),
    ) {
        for (range, original) in self.overlaps(range.clone()) {
            let mut cursor = range.start;
            for (replaced, _) in overlay.overlaps(range.clone()) {
                if cursor < replaced.start {
                    visit(cursor..replaced.start, original);
                }
                cursor = replaced.end;
            }
            if cursor < range.end {
                visit(cursor..range.end, original);
            }
        }
        for (range, replacement) in overlay.overlaps(range) {
            visit(range, replacement);
        }
    }
}
