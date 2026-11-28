//! Disjoint authority intervals. Adjacent equal owners stay one range.
//! The overlay contains only this queue cut, stored inline while small.
use rangemap::RangeMap;
use std::{iter::Peekable, ops::Range};
mod flat;
mod iter;
pub(in crate::graphics::guest_memory) use iter::HoleCursor;
use iter::{HolesIter, IntoRangesIter, OverlapsIter, RangesIter, RawIter};

const FLAT_LIMIT: usize = 512;

enum Backing<T> {
    Flat(Vec<(Range<u64>, T)>),
    Tree(RangeMap<u64, T>),
}

pub(in crate::graphics::guest_memory) struct Intervals<T> {
    backing: Backing<T>,
    // Conservative bounding envelope of stored intervals ([min, max)).
    // Empty iff backing has no intervals; always a superset of every stored range.
    min: u64,
    max: u64,
}

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self {
            backing: Backing::Flat(Vec::new()),
            min: u64::MAX,
            max: 0,
        }
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    #[inline]
    pub fn any(&self) -> bool {
        match &self.backing {
            Backing::Flat(v) => !v.is_empty(),
            Backing::Tree(m) => !m.is_empty(),
        }
    }

    #[inline]
    fn outside(&self, start: u64, end: u64) -> bool {
        !self.any() || end <= self.min || start >= self.max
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
        if !self.any() {
            self.backing = Backing::Flat(Vec::new());
            self.min = u64::MAX;
            self.max = 0;
        }
    }

    #[inline]
    fn maybe_promote(&mut self) {
        if let Backing::Flat(v) = &mut self.backing
            && v.len() > FLAT_LIMIT
        {
            let mut map = RangeMap::new();
            for (r, val) in std::mem::take(v) {
                map.insert(r, val);
            }
            self.backing = Backing::Tree(map);
        }
    }

    fn bounds(&self) -> Option<(u64, u64, usize)> {
        match &self.backing {
            Backing::Flat(v) => v
                .first()
                .map(|(first, _)| (first.start, v.last().unwrap().0.end, v.len())),
            Backing::Tree(m) => m
                .first_range_value()
                .map(|(first, _)| (first.start, m.last_range_value().unwrap().0.end, m.len())),
        }
    }

    pub fn any_overlap(&self, range: Range<u64>) -> bool {
        if range.is_empty() || self.outside(range.start, range.end) {
            return false;
        }
        match &self.backing {
            Backing::Flat(v) => flat::any_overlap(v, &range),
            Backing::Tree(m) => m.overlaps(&range),
        }
    }

    pub fn at(&self, addr: u64) -> Option<&T> {
        if !self.any() || addr < self.min || addr >= self.max {
            return None;
        }
        match &self.backing {
            Backing::Flat(v) => flat::at(v, addr),
            Backing::Tree(m) => m.get(&addr),
        }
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
        match &self.backing {
            Backing::Flat(v) => HolesIter::Flat(flat::holes(v, range)),
            Backing::Tree(m) => HolesIter::Tree(m.gaps(range).filter(|hole| !hole.is_empty())),
        }
    }

    pub fn hole_cursor(&self) -> HoleCursor<'_, T> {
        HoleCursor {
            intervals: self,
            gap_start: if self.any() { u64::MAX } else { 0 },
            covered: u64::MAX..u64::MAX,
        }
    }

    pub fn overlaps(&self, range: Range<u64>) -> impl Iterator<Item = (Range<u64>, &T)> {
        if self.outside(range.start, range.end) {
            return OverlapsIter::Empty;
        }
        match &self.backing {
            Backing::Flat(v) => OverlapsIter::Flat(flat::overlaps(v, range)),
            Backing::Tree(m) => OverlapsIter::Tree {
                inner: m.overlapping(range.clone()),
                query: range,
            },
        }
    }

    /// Positive coverage of the entire half-open range by one retained owner.
    pub fn covers(&self, range: &Range<u64>, value: &T) -> bool {
        if !self.any() || range.start < self.min || range.end > self.max {
            return false;
        }
        match &self.backing {
            Backing::Flat(v) => flat::covers(v, range, value),
            Backing::Tree(m) => m
                .get_key_value(&range.start)
                .is_some_and(|(stored, old)| stored.end >= range.end && old == value),
        }
    }

    pub fn set(&mut self, range: Range<u64>, value: T) {
        if range.is_empty() || self.covers(&range, &value) {
            return;
        }
        self.note_insert(range.start, range.end);
        match &mut self.backing {
            Backing::Flat(v) => {
                flat::set(v, range, value);
                self.maybe_promote();
            }
            Backing::Tree(m) => {
                m.insert(range, value);
            }
        }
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
        let outside = self.outside(first.start, end);
        if let Backing::Flat(v) = &self.backing
            && !outside
            && flat::covers_disjoint(v, ranges, &value)
        {
            return;
        }
        if matches!(self.backing, Backing::Flat(_)) {
            self.note_insert(first.start, end);
            if let Backing::Flat(v) = &mut self.backing {
                flat::set_disjoint(v, ranges, value);
            }
            self.maybe_promote();
            return;
        }
        if outside {
            self.insert_disjoint(ranges.iter().cloned(), value);
            return;
        }
        let mut original = self.overlaps_raw(first.start..end).peekable();
        let changed: Vec<_> = ranges
            .iter()
            .filter(|range| {
                while original
                    .next_if(|(old, _)| old.end <= range.start)
                    .is_some()
                {}
                !original.peek().is_some_and(|(old, owner)| {
                    old.start <= range.start && range.end <= old.end && *owner == &value
                })
            })
            .cloned()
            .collect();
        self.insert_disjoint(changed.into_iter(), value);
    }

    fn overlaps_raw(&self, query: Range<u64>) -> RawIter<'_, T> {
        match &self.backing {
            Backing::Flat(v) => RawIter::Flat(flat::overlapping(v, query).iter()),
            Backing::Tree(m) => RawIter::Tree(m.overlapping(query)),
        }
    }

    fn insert_disjoint(&mut self, ranges: impl Iterator<Item = Range<u64>>, value: T) {
        let mut ranges = ranges.peekable();
        let mut value = Some(value);
        while let Some(mut range) = ranges.next() {
            while let Some(next) = ranges.next_if(|next| next.start == range.end) {
                range.end = next.end;
            }
            self.note_insert(range.start, range.end);
            let val = if ranges.peek().is_none() {
                value.take().unwrap()
            } else {
                value.as_ref().unwrap().clone()
            };
            match &mut self.backing {
                Backing::Flat(v) => flat::set(v, range, val),
                Backing::Tree(m) => m.insert(range, val),
            }
        }
        self.maybe_promote();
    }

    pub fn remove(&mut self, range: Range<u64>) {
        if range.is_empty() || self.outside(range.start, range.end) {
            return;
        }
        match &mut self.backing {
            Backing::Flat(v) => {
                flat::remove(v, range);
                self.maybe_promote();
            }
            Backing::Tree(m) => {
                m.remove(range);
            }
        }
        self.note_remove();
    }

    /// Subtract an immutable sorted write footprint from existing observations.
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

    pub fn remove_overlaps<U: Clone + PartialEq>(&mut self, written: &Intervals<U>) {
        if !self.any() {
            return;
        }
        let Some((start, end, len)) = written.bounds() else {
            return;
        };
        if len == 1 {
            self.remove(start..end);
            return;
        }
        if self.outside(start, end) {
            return;
        }
        self.subtract(start..end, |stored| {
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
        for (stored, value) in self.overlaps_raw(envelope) {
            let mut cuts = cuts(stored.clone()).peekable();
            let Some(first) = cuts.next() else { continue };
            if cuts.peek().is_none() {
                removals.push(first);
                continue;
            }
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
            match &mut self.backing {
                Backing::Flat(v) => flat::remove(v, range),
                Backing::Tree(m) => m.remove(range),
            }
        }
        for (range, value) in survivors {
            match &mut self.backing {
                Backing::Flat(v) => flat::set(v, range, value),
                Backing::Tree(m) => m.insert(range, value),
            }
        }
        self.maybe_promote();
        self.note_remove();
    }

    pub fn into_ranges(self) -> impl Iterator<Item = (Range<u64>, T)> {
        match self.backing {
            Backing::Flat(v) => IntoRangesIter::Flat(v.into_iter()),
            Backing::Tree(m) => IntoRangesIter::Tree(m.into_iter()),
        }
    }

    pub fn ranges(&self) -> impl Iterator<Item = (&Range<u64>, &T)> {
        match &self.backing {
            Backing::Flat(v) => RangesIter::Flat(v.iter()),
            Backing::Tree(m) => RangesIter::Tree(m.iter()),
        }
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

#[inline]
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
