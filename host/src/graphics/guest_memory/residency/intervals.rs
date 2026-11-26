//! Disjoint authority intervals; the overlay contains only this queue cut.
//!
//! Runs stay in this `BTreeMap`. `rangemap` 1.9.0 coalesces equal owners, but
//! its insert and remove clone neighbours and rebalance one run, which is
//! slower here for a tiled publish, an unchanged proof, hole retention, and
//! revocation than one ordered pass.
use std::{collections::BTreeMap, ops::Range};

pub(in crate::graphics::guest_memory) struct Intervals<T>(BTreeMap<u64, (u64, T)>);

#[derive(Default)]
pub(in crate::graphics::guest_memory) struct Splice {
    pub removed: usize,
    pub inserted: usize,
    /// Existing nodes inside the candidate envelope left in place.
    pub retained: usize,
}

impl<T> Default for Intervals<T> {
    fn default() -> Self {
        Self(BTreeMap::new())
    }
}

impl<T: Clone + PartialEq> Intervals<T> {
    pub fn any(&self) -> bool {
        !self.0.is_empty()
    }

    pub fn any_overlap(&self, range: Range<u64>) -> bool {
        !range.is_empty()
            && self
                .0
                .range(..range.end)
                .next_back()
                .is_some_and(|(_, (end, _))| *end > range.start)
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

    /// Positive coverage of the entire half-open range by one retained owner.
    pub fn covers(&self, range: &Range<u64>, value: &T) -> bool {
        self.0
            .range(..=range.start)
            .next_back()
            .is_some_and(|(_, (end, old))| *end >= range.end && old == value)
    }

    pub fn set(&mut self, range: Range<u64>, value: T) {
        if self.covers(&range, &value) {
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

    /// Apply one value to sorted, disjoint nonempty runs. Keep untouched hole
    /// nodes in place; reconstruct only intersections and equal boundary neighbours.
    /// This changes only the owner plane; write history remains with its caller.
    pub fn set_disjoint(&mut self, ranges: &[Range<u64>], value: T) -> Splice {
        let Some(first) = ranges.first() else {
            return Splice::default();
        };
        if ranges.len() == 1 {
            self.set(first.clone(), value);
            return Splice::default();
        }
        let end = ranges.last().unwrap().end;
        // A retained exact plane is already a complete result. The ordered
        // cursor avoids a separate tree search for every run in that proof.
        let unchanged = {
            let mut original = self.overlaps(first.start..end).peekable();
            ranges.iter().all(|range| {
                let mut at = range.start;
                while at < range.end {
                    let (next, old) = plane_at(&mut original, at, range.end);
                    if old != Some(&value) {
                        return false;
                    }
                    at = next;
                }
                true
            })
        };
        if unchanged {
            return Splice::default();
        }
        let start = self
            .0
            .range(..=first.start)
            .next_back()
            .filter(|(_, (prior_end, _))| *prior_end >= first.start)
            .map_or(first.start, |(&start, _)| start);
        // The footprint is sparse. Extracting its whole envelope would clone
        // and reinsert every unrelated owner in the holes. One ordered cursor
        // selects only intersections and same-owner neighbours for coalescing.
        let mut updates = ranges.iter().peekable();
        let mut retained = 0;
        let prior: Vec<_> = self
            .0
            .extract_if(start..=end, |&start, (end, owner)| {
                let same = *owner == value;
                let mut adjacent = false;
                while let Some(range) = updates.next_if(|r| r.end <= start) {
                    adjacent |= same && range.end == start;
                }
                let affected = adjacent
                    || updates
                        .peek()
                        .is_some_and(|range| range.start < *end || (same && range.start == *end));
                retained += usize::from(!affected);
                affected
            })
            .collect();
        let removed = prior.len();
        let limit = prior.last().map_or(end, |(_, (last, _))| (*last).max(end));
        let mut original = prior
            .iter()
            .map(|(start, (end, value))| (*start..*end, value))
            .peekable();
        let mut updates = ranges
            .iter()
            .map(|range| (range.clone(), &value))
            .peekable();
        let mut output = Vec::with_capacity(ranges.len() + prior.len());
        let mut at = start;
        while at < limit {
            let (next, replacement) = plane_at(&mut updates, at, limit);
            let (next, owner) = match replacement {
                Some(owner) => (next, Some(owner)),
                None => plane_at(&mut original, at, next),
            };
            if let Some(owner) = owner {
                append_interval(&mut output, at..next, owner);
            }
            at = next;
        }
        let inserted = output.len();
        if self.0.is_empty() {
            self.0 = output.into_iter().collect();
        } else {
            self.0.extend(output);
        }
        Splice {
            removed,
            inserted,
            retained,
        }
    }

    pub fn remove(&mut self, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        let tail = self
            .0
            .range_mut(..range.start)
            .next_back()
            .and_then(|(_, (end, value))| {
                if *end <= range.start {
                    return None;
                }
                let previous = *end;
                *end = range.start;
                (previous > range.end).then(|| (previous, value.clone()))
            });
        if let Some(tail) = tail {
            self.0.insert(range.end, tail);
            return;
        }
        // One ordered cursor erases the covered entries. Only the final
        // entry can cross the right boundary and retain a surviving suffix.
        if let Some((_, (end, value))) = self.0.extract_if(range.clone(), |_, _| true).last()
            && end > range.end
        {
            self.0.insert(range.end, (end, value));
        }
    }

    /// Subtract an immutable sorted write footprint from existing observations.
    /// Visit each affected tree node once and retain every unwritten hole.
    pub fn remove_disjoint(&mut self, ranges: &[Range<u64>]) {
        let Some(first) = ranges.first() else { return };
        let end = ranges.last().unwrap().end;
        let start = self
            .0
            .range(..first.start)
            .next_back()
            .filter(|(_, (last, _))| *last > first.start)
            .map_or(first.start, |(&start, _)| start);
        let mut survivors = Vec::new();
        self.0
            .extract_if(start..end, |&start, (end, value)| {
                let first = ranges.partition_point(|r| r.end <= start);
                let Some(write) = ranges.get(first).filter(|r| r.start < *end) else {
                    return false;
                };
                let mut at = start;
                for write in std::iter::once(write)
                    .chain(ranges[first + 1..].iter().take_while(|r| r.start < *end))
                {
                    if at < write.start {
                        survivors.push((at, (write.start, value.clone())));
                    }
                    at = write.end.min(*end);
                    if at == *end {
                        break;
                    }
                }
                if at < *end {
                    survivors.push((at, (*end, value.clone())));
                }
                true
            })
            .for_each(drop);
        self.0.extend(survivors);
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
        let mut survivors = Vec::new();
        self.0
            .extract_if(first..end, |&start, (end, value)| {
                let mut writes = written.overlaps(start..*end).peekable();
                if writes.peek().is_none() {
                    return false;
                }
                let mut at = start;
                for (range, _) in writes {
                    if at < range.start {
                        survivors.push((at, (range.start, value.clone())));
                    }
                    at = range.end;
                }
                if at < *end {
                    survivors.push((at, (*end, value.clone())));
                }
                true
            })
            .for_each(drop);
        self.0.extend(survivors);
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

fn append_interval<T: Clone + PartialEq>(
    output: &mut Vec<(u64, (u64, T))>,
    range: Range<u64>,
    value: &T,
) {
    if let Some((_, (end, prior))) = output.last_mut()
        && *end == range.start
        && &*prior == value
    {
        *end = range.end;
    } else {
        output.push((range.start, (range.end, value.clone())));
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
