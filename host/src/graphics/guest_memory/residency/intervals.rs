//! Disjoint authority intervals. Adjacent equal owners stay one range.
//! The overlay contains only this queue cut.
use rangemap::RangeMap;
use std::{
    iter::Peekable,
    ops::{ControlFlow, Range},
};

pub(in crate::graphics::guest_memory) struct Intervals<T> {
    map: RangeMap<u64, T>,
    // Conservative bounding envelope of stored intervals ([min, max)).
    // Empty iff map.is_empty(); always a superset of every stored range.
    min: u64,
    max: u64,
}

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self {
            map: RangeMap::new(),
            min: u64::MAX,
            max: 0,
        }
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    #[inline]
    pub fn any(&self) -> bool {
        !self.map.is_empty()
    }

    #[inline]
    fn outside(&self, start: u64, end: u64) -> bool {
        self.map.is_empty() || end <= self.min || start >= self.max
    }

    #[inline]
    fn note_insert(&mut self, start: u64, end: u64) {
        if start < self.min {
            self.min = start;
        }
        if end > self.max {
            self.max = end;
        }
    }

    #[inline]
    fn note_remove(&mut self) {
        if self.map.is_empty() {
            self.min = u64::MAX;
            self.max = 0;
        }
    }

    pub fn any_overlap(&self, range: Range<u64>) -> bool {
        !range.is_empty() && !self.outside(range.start, range.end) && self.map.overlaps(&range)
    }

    pub fn at(&self, addr: u64) -> Option<&T> {
        if self.map.is_empty() || addr < self.min || addr >= self.max {
            return None;
        }
        self.map.get(&addr)
    }

    pub fn gaps(&self, range: Range<u64>) -> Vec<Range<u64>> {
        if range.is_empty() {
            return Vec::new();
        }
        if self.outside(range.start, range.end) {
            return vec![range];
        }
        self.holes(&range).collect()
    }

    pub fn holes<'a>(&'a self, range: &'a Range<u64>) -> impl Iterator<Item = Range<u64>> + 'a {
        self.map.gaps(range).filter(|hole| !hole.is_empty())
    }

    pub fn hole_cursor(&self) -> HoleCursor<'_, T> {
        HoleCursor {
            intervals: self,
            gap_start: if self.any() { u64::MAX } else { 0 },
            covered: u64::MAX..u64::MAX,
        }
    }

    pub fn overlaps(&self, range: Range<u64>) -> impl Iterator<Item = (Range<u64>, &T)> {
        let query = if self.outside(range.start, range.end) {
            0..0
        } else {
            range.clone()
        };
        self.map
            .overlapping(query)
            .filter_map(move |(stored, value)| clip(stored, &range).map(|part| (part, value)))
    }

    /// Positive coverage of the entire half-open range by one retained owner.
    pub fn covers(&self, range: &Range<u64>, value: &T) -> bool {
        if self.map.is_empty() || range.start < self.min || range.end > self.max {
            return false;
        }
        self.map
            .get_key_value(&range.start)
            .is_some_and(|(stored, old)| stored.end >= range.end && old == value)
    }

    pub fn set(&mut self, range: Range<u64>, value: T) {
        if range.is_empty() || self.covers(&range, &value) {
            return;
        }
        self.note_insert(range.start, range.end);
        self.map.insert(range, value);
    }

    /// Apply one value to sorted, disjoint nonempty runs. A single cursor
    /// proves which runs already hold that owner; only those that do not are
    /// inserted. Untouched hole nodes stay in place.
    pub fn set_disjoint(&mut self, ranges: &[Range<u64>], value: T) {
        let Some(first) = ranges.first() else {
            return;
        };
        if ranges.len() == 1 {
            self.set(first.clone(), value);
            return;
        }
        let end = ranges.last().unwrap().end;
        if self.outside(first.start, end) {
            self.insert_disjoint(ranges.iter().cloned(), value);
            return;
        }
        let mut original = self.map.overlapping(first.start..end).peekable();
        let changed: Vec<_> = ranges
            .iter()
            .filter(|range| {
                while original
                    .next_if(|(old, _)| old.end <= range.start)
                    .is_some()
                {}
                // RangeMap merges adjacent equal owners, so full coverage
                // by this owner can only be one stored interval.
                !original.peek().is_some_and(|(old, owner)| {
                    old.start <= range.start && range.end <= old.end && *owner == &value
                })
            })
            .cloned()
            .collect();
        self.insert_disjoint(changed.into_iter(), value);
    }

    fn insert_disjoint(&mut self, ranges: impl Iterator<Item = Range<u64>>, value: T) {
        let mut ranges = ranges.peekable();
        while let Some(mut range) = ranges.next() {
            while let Some(next) = ranges.next_if(|next| next.start == range.end) {
                range.end = next.end;
            }
            self.note_insert(range.start, range.end);
            if ranges.peek().is_none() {
                self.map.insert(range, value);
                break;
            }
            self.map.insert(range, value.clone());
        }
    }

    pub fn remove(&mut self, range: Range<u64>) {
        if !range.is_empty() && !self.outside(range.start, range.end) {
            self.map.remove(range);
            self.note_remove();
        }
    }

    /// Subtract an immutable sorted write footprint from existing observations.
    /// Visit each stored node once and retain every unwritten hole.
    pub fn remove_disjoint(&mut self, ranges: &[Range<u64>]) {
        let Some(first) = ranges.first() else {
            return;
        };
        if ranges.len() == 1 {
            self.remove(first.clone());
            return;
        }
        let end = ranges.last().unwrap().end;
        if self.outside(first.start, end) {
            return;
        }
        self.subtract(first.start..end, |stored| {
            let first_write = ranges.partition_point(|range| range.end <= stored.start);
            ranges[first_write..]
                .iter()
                .take_while({
                    let end = stored.end;
                    move |write| write.start < end
                })
                .filter_map(move |write| clip(write, &stored))
        });
    }

    /// Revoke only the existing receipts intersected by this cut. A tiled
    /// image can contribute thousands of runs while the CPU has observed
    /// only a handful of spans. Search from those observers and replace each
    /// touched node once, retaining every exact hole in the write footprint.
    pub fn remove_overlaps<U: Clone + PartialEq>(&mut self, written: &Intervals<U>) {
        if self.map.is_empty() {
            return;
        }
        let Some((first, _)) = written.map.first_range_value() else {
            return;
        };
        if written.map.len() == 1 {
            self.remove(first.clone());
            return;
        }
        let end = written.map.last_range_value().unwrap().0.end;
        if self.outside(first.start, end) {
            return;
        }
        self.subtract(first.start..end, |stored| {
            written.overlaps(stored).map(|(cut, _)| cut)
        });
    }

    fn subtract<I: Iterator<Item = Range<u64>>>(
        &mut self,
        envelope: Range<u64>,
        cuts: impl Fn(Range<u64>) -> I,
    ) {
        let mut removals = Vec::new();
        let mut survivors = Vec::new();
        for (stored, value) in self.map.overlapping(envelope) {
            let mut cuts = cuts(stored.clone()).peekable();
            let Some(first) = cuts.next() else { continue };
            if cuts.peek().is_none() {
                removals.push(first);
                continue;
            }
            // Multiple cuts in one node: remove once, then restore exact
            // survivors, without repeatedly splitting a shrinking tail.
            removals.push(stored.clone());
            let mut at = stored.start;
            for cut in std::iter::once(first).chain(cuts) {
                if at < cut.start {
                    survivors.push((at..cut.start, value.clone()));
                }
                at = cut.end;
            }
            if at < stored.end {
                survivors.push((at..stored.end, value.clone()));
            }
        }
        for range in removals {
            self.map.remove(range);
        }
        for (range, value) in survivors {
            self.map.insert(range, value);
        }
        self.note_remove();
    }

    pub fn into_ranges(self) -> impl Iterator<Item = (Range<u64>, T)> {
        self.map.into_iter()
    }

    pub fn ranges(&self) -> impl Iterator<Item = (&Range<u64>, &T)> {
        self.map.iter()
    }

    pub fn visible(&self, overlay: &Self, range: Range<u64>, visit: impl FnMut(Range<u64>, &T)) {
        self.visible_ranges(overlay, std::slice::from_ref(&range), visit)
    }

    pub fn try_visible<E>(
        &self,
        overlay: &Self,
        range: &Range<u64>,
        visit: impl FnMut(Range<u64>, &T) -> Result<(), E>,
    ) -> Result<(), E> {
        self.try_visible_ranges(overlay, std::slice::from_ref(range), visit)
    }

    /// The tiling owner supplies sorted disjoint runs. Walk both authority
    /// planes once; the envelope grants no access to gaps between texel runs.
    pub fn visible_ranges(
        &self,
        overlay: &Self,
        ranges: &[Range<u64>],
        mut visit: impl FnMut(Range<u64>, &T),
    ) {
        let result: Result<(), std::convert::Infallible> =
            self.try_visible_ranges(overlay, ranges, |part, owner| {
                visit(part, owner);
                Ok(())
            });
        match result {
            Ok(()) => (),
            Err(never) => match never {},
        }
    }

    fn try_visible_ranges<E>(
        &self,
        overlay: &Self,
        ranges: &[Range<u64>],
        mut visit: impl FnMut(Range<u64>, &T) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(first) = ranges.first() else {
            return Ok(());
        };
        let envelope = first.start..ranges.last().unwrap().end;
        if overlay.outside(envelope.start, envelope.end) {
            if self.outside(envelope.start, envelope.end) {
                return Ok(());
            }
            let mut original = self.overlaps(envelope).peekable();
            for range in ranges {
                let mut at = range.start;
                while at < range.end {
                    let (end, prior) = plane_at(&mut original, at, range.end);
                    if let Some(owner) = prior {
                        visit(at..end, owner)?;
                    }
                    at = end;
                }
            }
            return Ok(());
        }
        let mut original = self.overlaps(envelope.clone()).peekable();
        let mut pending = overlay.overlaps(envelope).peekable();
        for range in ranges {
            let mut at = range.start;
            while at < range.end {
                let (next, replacement) = plane_at(&mut pending, at, range.end);
                if let Some(owner) = replacement {
                    visit(at..next, owner)?;
                    at = next;
                } else {
                    let (end, prior) = plane_at(&mut original, at, next);
                    if let Some(owner) = prior {
                        visit(at..end, owner)?;
                    }
                    at = end;
                }
            }
        }
        Ok(())
    }
}

/// One immutable ledger loan. The interval before the remembered covered run
/// is known empty back to the last seek. Sparse queries beyond either end seek
/// directly rather than walking unrelated authority between two input rows.
pub(in crate::graphics::guest_memory) struct HoleCursor<'a, T> {
    intervals: &'a Intervals<T>,
    gap_start: u64,
    covered: Range<u64>,
}

impl<T: Clone + PartialEq> HoleCursor<'_, T> {
    pub fn try_visit<B>(
        &mut self,
        range: &Range<u64>,
        mut hole: impl FnMut(Range<u64>) -> ControlFlow<B>,
    ) -> ControlFlow<B> {
        let mut at = range.start;
        if at >= range.end {
            return ControlFlow::Continue(());
        }
        if at >= self.gap_start && at < self.covered.end {
            if at < self.covered.start {
                hole(at..range.end.min(self.covered.start))?;
            }
            if range.end <= self.covered.end {
                return ControlFlow::Continue(());
            }
            at = self.covered.end;
        }
        if self.intervals.outside(at, range.end) {
            if at < range.end {
                hole(at..range.end)?;
            }
            return ControlFlow::Continue(());
        }
        for (covered, _) in self.intervals.map.overlapping(at..u64::MAX) {
            self.gap_start = at;
            self.covered = covered.clone();
            if at < covered.start {
                hole(at..range.end.min(covered.start))?;
            }
            if range.end <= covered.end {
                return ControlFlow::Continue(());
            }
            at = covered.end;
        }
        self.gap_start = at;
        self.covered = u64::MAX..u64::MAX;
        if at < range.end {
            hole(at..range.end)?;
        }
        ControlFlow::Continue(())
    }
}

fn clip(stored: &Range<u64>, query: &Range<u64>) -> Option<Range<u64>> {
    let range = stored.start.max(query.start)..stored.end.min(query.end);
    (!range.is_empty()).then_some(range)
}

fn plane_at<'a, T>(
    plane: &mut Peekable<impl Iterator<Item = (Range<u64>, &'a T)>>,
    at: u64,
    limit: u64,
) -> (u64, Option<&'a T>) {
    while plane.next_if(|(range, _)| range.end <= at).is_some() {}
    match plane.peek() {
        Some((range, value)) if range.start <= at => (range.end.min(limit), Some(*value)),
        Some((range, _)) => (range.start.min(limit), None),
        None => (limit, None),
    }
}
