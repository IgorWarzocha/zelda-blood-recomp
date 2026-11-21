//! Disjoint authority intervals; the overlay contains only this queue cut.
use std::{collections::BTreeMap, ops::Range};

pub(in crate::graphics::guest_memory) struct Intervals<T>(BTreeMap<u64, (u64, T)>);

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn ranges(&self) -> impl Iterator<Item = (Range<u64>, &T)> {
        self.0
            .iter()
            .map(|(&start, (end, value))| (start..*end, value))
    }

    pub fn at(&self, addr: u64) -> Option<&T> {
        self.0
            .range(..=addr)
            .next_back()
            .and_then(|(_, (end, v))| (addr < *end).then_some(v))
    }
    pub fn gaps(&self, range: Range<u64>) -> Vec<Range<u64>> {
        let mut cursor = range.start;
        let mut out = Vec::new();
        for (part, _) in self.overlaps(range.clone()) {
            if cursor < part.start {
                out.push(cursor..part.start);
            }
            cursor = part.end;
        }
        if cursor < range.end {
            out.push(cursor..range.end);
        }
        out
    }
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

    /// Revoke only the existing receipts intersected by this cut. A tiled
    /// image can contribute thousands of runs while the CPU has observed
    /// only a handful of spans. Search from those observers and replace each
    /// touched node once, retaining every exact hole in the write footprint.
    pub fn remove_overlaps<U: Clone + PartialEq>(&mut self, written: &Intervals<U>) {
        let Some((&first, _)) = written.0.first_key_value() else {
            return;
        };
        let end = written.0.last_key_value().unwrap().1.0;
        let first = self
            .0
            .range(..first)
            .next_back()
            .filter(|(_, (last, _))| *last > first)
            .map_or(first, |(&start, _)| start);
        let mut edits = Vec::new();
        for (&start, (end, value)) in self.0.range(first..end) {
            let mut writes = written.overlaps(start..*end).peekable();
            if writes.peek().is_none() {
                continue;
            }
            let mut at = start;
            let mut survivors = Vec::new();
            for (range, _) in writes {
                if at < range.start {
                    survivors.push(at..range.start);
                }
                at = range.end;
            }
            if at < *end {
                survivors.push(at..*end);
            }
            edits.push((start, value.clone(), survivors));
        }
        for (start, value, survivors) in edits {
            self.0.remove(&start);
            for range in survivors {
                self.0.insert(range.start, (range.end, value.clone()));
            }
        }
    }

    pub fn commit(&mut self, overlay: Self) {
        for (start, (end, value)) in overlay.0 {
            self.set(start..end, value);
        }
    }

    pub fn into_ranges(self) -> impl Iterator<Item = (Range<u64>, T)> {
        self.0
            .into_iter()
            .map(|(start, (end, value))| (start..end, value))
    }

    pub fn visible(&self, overlay: &Self, range: Range<u64>, visit: impl FnMut(Range<u64>, &T)) {
        self.visible_ranges(overlay, std::slice::from_ref(&range), visit)
    }

    /// The tiling owner supplies sorted disjoint runs. Walk both authority
    /// planes once; the envelope grants no access to gaps between texel runs.
    pub fn visible_ranges(
        &self,
        overlay: &Self,
        ranges: &[Range<u64>],
        mut visit: impl FnMut(Range<u64>, &T),
    ) {
        let Some(first) = ranges.first() else { return };
        let envelope = first.start..ranges.last().unwrap().end;
        let mut original = self.overlaps(envelope.clone()).peekable();
        let mut pending = overlay.overlaps(envelope).peekable();
        for range in ranges {
            let mut at = range.start;
            while at < range.end {
                let (next, replacement) = plane_at(&mut pending, at, range.end);
                if let Some(owner) = replacement {
                    visit(at..next, owner);
                    at = next;
                } else {
                    let (end, prior) = plane_at(&mut original, at, next);
                    if let Some(owner) = prior {
                        visit(at..end, owner);
                    }
                    at = end;
                }
            }
        }
    }
}

fn plane_at<'a, T>(
    plane: &mut std::iter::Peekable<impl Iterator<Item = (Range<u64>, &'a T)>>,
    at: u64,
    limit: u64,
) -> (u64, Option<&'a T>) {
    while plane.next_if(|(r, _)| r.end <= at).is_some() {}
    match plane.peek() {
        Some((r, v)) if r.start <= at => (r.end.min(limit), Some(*v)),
        Some((r, _)) => (r.start.min(limit), None),
        None => (limit, None),
    }
}
