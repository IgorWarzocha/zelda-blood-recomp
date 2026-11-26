//! Disjoint authority intervals. Adjacent equal owners stay one range.
//! The overlay contains only this queue cut.
use rangemap::RangeMap;
use std::{iter::Peekable, ops::Range};

pub(in crate::graphics::guest_memory) struct Intervals<T>(RangeMap<u64, T>);

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self(RangeMap::new())
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn any_overlap(&self, range: Range<u64>) -> bool {
        !range.is_empty() && self.0.overlaps(&range)
    }

    pub fn at(&self, addr: u64) -> Option<&T> {
        self.0.get(&addr)
    }

    pub fn gaps(&self, range: Range<u64>) -> Vec<Range<u64>> {
        self.0.gaps(&range).collect()
    }

    pub fn overlaps(&self, range: Range<u64>) -> impl Iterator<Item = (Range<u64>, &T)> {
        let start = range.start;
        let end = range.end;
        self.0
            .overlapping(range)
            .filter_map(move |(stored, value)| {
                let lo = stored.start.max(start);
                let hi = stored.end.min(end);
                (lo < hi).then(|| (lo..hi, value))
            })
    }

    /// Positive coverage of the entire half-open range by one retained owner.
    pub fn covers(&self, range: &Range<u64>, value: &T) -> bool {
        self.0
            .get_key_value(&range.start)
            .is_some_and(|(stored, old)| stored.end >= range.end && old == value)
    }

    pub fn set(&mut self, range: Range<u64>, value: T) {
        if range.is_empty() || self.covers(&range, &value) {
            return;
        }
        self.0.insert(range, value);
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
        let changed = {
            let mut original = self.overlaps(first.start..end).peekable();
            let mut changed = Vec::new();
            for (index, range) in ranges.iter().enumerate() {
                let mut at = range.start;
                let mut same = true;
                while at < range.end {
                    let (next, old) = plane_at(&mut original, at, range.end);
                    same &= old == Some(&value);
                    at = next;
                }
                if !same {
                    changed.push(index);
                }
            }
            changed
        };
        let mut changed = changed.into_iter();
        let Some(mut index) = changed.next() else {
            return;
        };
        loop {
            let mut current = ranges[index].clone();
            let Some(next) = changed.next() else {
                self.0.insert(current, value);
                return;
            };
            index = next;
            while ranges[index].start == current.end {
                current.end = ranges[index].end;
                match changed.next() {
                    Some(next) => index = next,
                    None => {
                        self.0.insert(current, value);
                        return;
                    }
                }
            }
            self.0.insert(current, value.clone());
        }
    }

    pub fn remove(&mut self, range: Range<u64>) {
        if !range.is_empty() {
            self.0.remove(range);
        }
    }

    /// Subtract an immutable sorted write footprint from existing observations.
    /// Visit each stored node once and retain every unwritten hole.
    pub fn remove_disjoint(&mut self, ranges: &[Range<u64>]) {
        let Some(first) = ranges.first() else {
            return;
        };
        let end = ranges.last().unwrap().end;
        let mut rebuilds = Vec::new();
        for (stored, value) in self.0.overlapping(first.start..end) {
            let mut pieces = Vec::new();
            let mut at = stored.start;
            let mut hit = false;
            let first_write = ranges.partition_point(|range| range.end <= stored.start);
            for write in ranges[first_write..]
                .iter()
                .take_while(|range| range.start < stored.end)
            {
                hit = true;
                if at < write.start {
                    pieces.push(at..write.start);
                }
                at = write.end.min(stored.end);
                if at == stored.end {
                    break;
                }
            }
            if hit {
                if at < stored.end {
                    pieces.push(at..stored.end);
                }
                rebuilds.push((stored.start..stored.end, pieces, value.clone()));
            }
        }
        for (stored, pieces, value) in rebuilds {
            punch(&mut self.0, stored, pieces, value);
        }
    }

    /// Revoke only the existing receipts intersected by this cut. A tiled
    /// image can contribute thousands of runs while the CPU has observed
    /// only a handful of spans. Search from those observers and replace each
    /// touched node once, retaining every exact hole in the write footprint.
    pub fn remove_overlaps<U: Clone + PartialEq>(&mut self, written: &Intervals<U>) {
        let Some((first, _)) = written.0.first_range_value() else {
            return;
        };
        let end = written.0.last_range_value().unwrap().0.end;
        let mut rebuilds = Vec::new();
        for (stored, value) in self.0.overlapping(first.start..end) {
            let mut pieces = Vec::new();
            let mut at = stored.start;
            let mut hit = false;
            for (cut, _) in written.overlaps(stored.start..stored.end) {
                hit = true;
                if at < cut.start {
                    pieces.push(at..cut.start);
                }
                at = cut.end;
            }
            if hit {
                if at < stored.end {
                    pieces.push(at..stored.end);
                }
                rebuilds.push((stored.start..stored.end, pieces, value.clone()));
            }
        }
        for (stored, pieces, value) in rebuilds {
            punch(&mut self.0, stored, pieces, value);
        }
    }

    pub fn into_ranges(self) -> impl Iterator<Item = (Range<u64>, T)> {
        self.0.into_iter()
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
        let Some(first) = ranges.first() else {
            return;
        };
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

fn punch<T: Clone + PartialEq>(
    map: &mut RangeMap<u64, T>,
    stored: Range<u64>,
    mut pieces: Vec<Range<u64>>,
    value: T,
) {
    map.remove(stored);
    let Some(last) = pieces.pop() else {
        return;
    };
    for piece in pieces {
        map.insert(piece, value.clone());
    }
    map.insert(last, value);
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
