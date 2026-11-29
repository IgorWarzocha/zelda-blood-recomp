//! Disjoint authority intervals. Adjacent equal owners stay one range.
//! Small cuts live inline in sorted SoA flat vectors; large cuts use chunked sorted vectors.
use std::{iter::Peekable, ops::Range};
mod chunked;
mod flat;
mod iter;
pub(in crate::graphics::guest_memory) use iter::HoleCursor;
use iter::{HolesIter, IntoRangesIter, OverlapsIter, RangesIter, RawIter};

const FLAT_LIMIT: usize = 512;

enum Backing<T> {
    Flat(flat::Flat<T>),
    Chunked(chunked::Chunked<T>),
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
            backing: Backing::Flat(flat::Flat::default()),
            min: u64::MAX,
            max: 0,
        }
    }
}

impl<T> Intervals<T> {
    pub fn clear(&mut self) {
        match &mut self.backing {
            Backing::Flat(v) => v.clear(),
            Backing::Chunked(_) => self.backing = Backing::Flat(flat::Flat::default()),
        }
        self.min = u64::MAX;
        self.max = 0;
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    #[inline]
    pub fn any(&self) -> bool {
        match &self.backing {
            Backing::Flat(v) => !v.is_empty(),
            Backing::Chunked(c) => !c.is_empty(),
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
            self.backing = Backing::Flat(flat::Flat::default());
            self.min = u64::MAX;
            self.max = 0;
        }
    }

    #[inline]
    fn refresh_envelope(&mut self) {
        match &self.backing {
            Backing::Flat(v) => {
                if v.is_empty() {
                    self.min = u64::MAX;
                    self.max = 0;
                } else {
                    self.min = v.first_start();
                    self.max = v.last_end();
                }
            }
            Backing::Chunked(c) => match c.min_max() {
                Some((min, max)) => {
                    self.min = min;
                    self.max = max;
                }
                None => {
                    self.backing = Backing::Flat(flat::Flat::default());
                    self.min = u64::MAX;
                    self.max = 0;
                }
            },
        }
    }

    #[inline]
    fn maybe_promote(&mut self) {
        if let Backing::Flat(v) = &mut self.backing
            && v.len() > FLAT_LIMIT
        {
            self.backing = Backing::Chunked(chunked::Chunked::from_sorted_flat(std::mem::take(v)));
        }
    }

    fn bounds(&self) -> Option<(u64, u64, usize)> {
        match &self.backing {
            Backing::Flat(v) => (!v.is_empty()).then(|| (v.first_start(), v.last_end(), v.len())),
            Backing::Chunked(c) => c.bounds(),
        }
    }

    pub fn any_overlap(&self, range: Range<u64>) -> bool {
        if range.is_empty() || self.outside(range.start, range.end) {
            return false;
        }
        match &self.backing {
            Backing::Flat(v) => flat::any_overlap(v, &range),
            Backing::Chunked(c) => c.any_overlap(&range),
        }
    }

    pub fn at(&self, addr: u64) -> Option<&T> {
        if !self.any() || addr < self.min || addr >= self.max {
            return None;
        }
        match &self.backing {
            Backing::Flat(v) => flat::at(v, addr),
            Backing::Chunked(c) => c.at(addr),
        }
    }

    pub fn at_covering(&self, range: &Range<u64>) -> Option<(Range<u64>, &T)> {
        if range.is_empty() || !self.any() || range.start < self.min || range.end > self.max {
            return None;
        }
        match &self.backing {
            Backing::Flat(v) => flat::at_covering(v, range),
            Backing::Chunked(c) => c.at_covering(range),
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
            Backing::Chunked(c) => HolesIter::Chunked(c.holes(range)),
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
            Backing::Chunked(c) => OverlapsIter::Chunked(c.overlaps(range)),
        }
    }

    pub fn overlaps_raw(&self, query: Range<u64>) -> impl Iterator<Item = (Range<u64>, &T)> {
        self.overlaps_raw_iter(query)
    }

    fn overlaps_raw_iter(&self, query: Range<u64>) -> RawIter<'_, T> {
        if query.is_empty() || self.outside(query.start, query.end) {
            return RawIter::Empty;
        }
        match &self.backing {
            Backing::Flat(v) => RawIter::Flat(flat::overlapping(v, query)),
            Backing::Chunked(c) => RawIter::Chunked(c.raw_overlaps(query)),
        }
    }

    /// Positive coverage of the entire half-open range by one retained owner.
    pub fn covers(&self, range: &Range<u64>, value: &T) -> bool {
        if !self.any() || range.start < self.min || range.end > self.max {
            return false;
        }
        match &self.backing {
            Backing::Flat(v) => flat::covers(v, range, value),
            Backing::Chunked(c) => c.covers(range, value),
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
            Backing::Chunked(c) => c.set(range, value),
        }
    }

    /// Apply one value to sorted, disjoint nonempty runs.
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
        match &mut self.backing {
            Backing::Flat(_) => {
                self.note_insert(first.start, end);
                if let Backing::Flat(v) = &mut self.backing {
                    flat::set_disjoint(v, ranges, value);
                }
                self.maybe_promote();
            }
            Backing::Chunked(c) => {
                if !outside && c.covers_disjoint(ranges, &value) {
                    return;
                }
                self.note_insert(first.start, end);
                if let Backing::Chunked(c) = &mut self.backing {
                    c.set_disjoint(ranges, value);
                }
            }
        }
    }

    /// Merge a disjoint overlay into `self` in O(N+M) (flat) or chunk-batched time.
    /// Entries where `keep(&v)` is `true` replace covered bytes; entries where
    /// `keep(&v)` is `false` remove covered bytes. `keep` is called once per overlay entry.
    pub fn merge_overlay(&mut self, overlay: Intervals<T>, keep: impl Fn(&T) -> bool) {
        if !overlay.any() {
            return;
        }
        let overlay_flat = match overlay.backing {
            Backing::Flat(f) => f,
            Backing::Chunked(c) => c.into_flat(),
        };
        match &mut self.backing {
            Backing::Flat(v) => {
                flat::merge_overlay(v, overlay_flat, &keep);
                self.maybe_promote();
            }
            Backing::Chunked(c) => {
                c.merge_overlay(overlay_flat, &keep);
            }
        }
        self.refresh_envelope();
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
            Backing::Chunked(c) => c.remove(range),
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
        for (stored, value) in self.overlaps_raw_iter(envelope) {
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
                Backing::Chunked(c) => c.remove(range),
            }
        }
        for (range, value) in survivors {
            match &mut self.backing {
                Backing::Flat(v) => flat::set(v, range, value),
                Backing::Chunked(c) => c.set(range, value),
            }
        }
        self.maybe_promote();
        self.note_remove();
    }

    pub fn into_ranges(self) -> impl Iterator<Item = (Range<u64>, T)> {
        match self.backing {
            Backing::Flat(v) => IntoRangesIter::Flat(v.into_iter()),
            Backing::Chunked(c) => IntoRangesIter::Chunked(c.into_ranges()),
        }
    }

    pub fn ranges(&self) -> impl Iterator<Item = (Range<u64>, &T)> {
        match &self.backing {
            Backing::Flat(v) => RangesIter::Flat(flat::raw_all(v)),
            Backing::Chunked(c) => RangesIter::Chunked(c.ranges()),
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
