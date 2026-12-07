//! Two-level sorted disjoint interval array for large residency overlays.
use super::flat::{self, Flat};
use std::{iter::FusedIterator, ops::Range};

const CHUNK_TARGET: usize = 192;
const CHUNK_MAX: usize = 384;

pub(super) struct Chunked<T> {
    starts: Vec<u64>,
    ends: Vec<u64>,
    chunks: Vec<Flat<T>>,
}

impl<T: Clone + PartialEq> Chunked<T> {
    pub(super) fn from_sorted_flat(v: Flat<T>) -> Self {
        let mut out = Self {
            starts: Vec::new(),
            ends: Vec::new(),
            chunks: Vec::new(),
        };
        if !v.is_empty() {
            out.rebuild_span(0, 0, v);
        }
        out
    }

    pub(super) fn into_flat(self) -> Flat<T> {
        let total = self.len();
        let mut out = Flat::with_capacity(total);
        for mut ch in self.chunks {
            out.append(&mut ch);
        }
        out
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.chunks.iter().map(Flat::len).sum()
    }

    #[inline]
    pub(super) fn min_max(&self) -> Option<(u64, u64)> {
        Some((*self.starts.first()?, *self.ends.last()?))
    }

    pub(super) fn bounds(&self) -> Option<(u64, u64, usize)> {
        let first = *self.starts.first()?;
        let last = *self.ends.last()?;
        Some((first, last, self.len()))
    }

    pub(super) fn at(&self, addr: u64) -> Option<&T> {
        let c = self.ends.partition_point(|&e| e <= addr);
        self.chunks.get(c).and_then(|ch| flat::at(ch, addr))
    }

    pub(super) fn at_covering(&self, range: &Range<u64>) -> Option<(Range<u64>, &T)> {
        let c = self.ends.partition_point(|&e| e <= range.start);
        self.chunks
            .get(c)
            .and_then(|ch| flat::at_covering(ch, range))
    }

    pub(super) fn at_covering_or_hole(&self, range: &Range<u64>) -> super::CoveringSpan<'_, T> {
        let c = self.ends.partition_point(|&e| e <= range.start);
        let prev_bound = if c > 0 { self.ends[c - 1] } else { 0 };
        let next_bound = self.starts.get(c + 1).copied().unwrap_or(u64::MAX);
        match self.chunks.get(c) {
            Some(ch) => flat::at_covering_or_hole(ch, range, prev_bound, next_bound),
            None => super::CoveringSpan::Hole(prev_bound..u64::MAX),
        }
    }

    pub(super) fn any_overlap(&self, range: &Range<u64>) -> bool {
        let c = self.ends.partition_point(|&e| e <= range.start);
        self.chunks
            .get(c)
            .is_some_and(|ch| flat::any_overlap(ch, range))
    }

    pub(super) fn probe_covering(&self, range: &Range<u64>) -> super::Covering<'_, T> {
        let c = self.ends.partition_point(|&e| e <= range.start);
        match self.chunks.get(c) {
            Some(ch) => flat::probe_covering(ch, range),
            None => super::Covering::Disjoint,
        }
    }

    pub(super) fn covers(&self, range: &Range<u64>, value: &T) -> bool {
        let c = self.ends.partition_point(|&e| e <= range.start);
        self.chunks
            .get(c)
            .is_some_and(|ch| flat::covers(ch, range, value))
    }

    pub(super) fn covers_disjoint(&self, ranges: &[Range<u64>], value: &T) -> bool {
        let Some(first) = ranges.first() else {
            return true;
        };
        let mut c = self.ends.partition_point(|&e| e <= first.start);
        let mut i = 0;
        while i < ranges.len() {
            while c < self.ends.len() && self.ends[c] <= ranges[i].start {
                c += 1;
            }
            let Some(chunk) = self.chunks.get(c) else {
                return false;
            };
            let chunk_end = self.ends[c];
            let start_i = i;
            while i < ranges.len() && ranges[i].start < chunk_end {
                if ranges[i].end > chunk_end {
                    return false;
                }
                i += 1;
            }
            let mut cur = chunk.ends.partition_point(|&e| e <= ranges[start_i].start);
            if !flat::covers_disjoint_cursor(chunk, &ranges[start_i..i], value, &mut cur) {
                return false;
            }
        }
        true
    }

    fn split_if_oversized(&mut self, c: usize) {
        if self.chunks[c].len() > CHUNK_MAX {
            let mid = self.chunks[c].len() / 2;
            let right = self.chunks[c].split_off(mid);
            self.ends[c] = self.chunks[c].last_end();
            self.starts.insert(c + 1, right.first_start());
            self.ends.insert(c + 1, right.last_end());
            self.chunks.insert(c + 1, right);
        }
    }

    fn rebuild_span(&mut self, lo_c: usize, hi_c: usize, mut merged: Flat<T>) {
        if merged.is_empty() {
            self.starts.drain(lo_c..hi_c);
            self.ends.drain(lo_c..hi_c);
            self.chunks.drain(lo_c..hi_c);
            return;
        }
        let n = merged.len();
        let num_chunks = n.div_ceil(CHUNK_TARGET);
        if num_chunks == 1 {
            let s = merged.first_start();
            let e = merged.last_end();
            if hi_c == lo_c + 1 {
                self.starts[lo_c] = s;
                self.ends[lo_c] = e;
                self.chunks[lo_c] = merged;
            } else {
                self.starts.splice(lo_c..hi_c, std::iter::once(s));
                self.ends.splice(lo_c..hi_c, std::iter::once(e));
                self.chunks.splice(lo_c..hi_c, std::iter::once(merged));
            }
            return;
        }
        let per = n.div_ceil(num_chunks);
        let mut new_chunks = Vec::with_capacity(num_chunks);
        // Split from back to front so the first chunk reuses `merged`'s allocations
        // and each tail chunk copies contiguous slices instead of element-by-element collect.
        let mut split_points = smallvec::SmallVec::<[usize; 16]>::new();
        let mut at = per;
        while at < n {
            split_points.push(at);
            at += per;
        }
        for &sp in split_points.iter().rev() {
            new_chunks.push(merged.split_off(sp));
        }
        new_chunks.push(merged);
        new_chunks.reverse();
        let mut new_starts = Vec::with_capacity(new_chunks.len());
        let mut new_ends = Vec::with_capacity(new_chunks.len());
        for ch in &new_chunks {
            new_starts.push(ch.first_start());
            new_ends.push(ch.last_end());
        }
        self.starts.splice(lo_c..hi_c, new_starts);
        self.ends.splice(lo_c..hi_c, new_ends);
        self.chunks.splice(lo_c..hi_c, new_chunks);
    }

    fn span_for(&self, start: u64, end: u64, value: &T) -> (usize, usize) {
        let mut lo_c = self.ends.partition_point(|&e| e < start);
        if lo_c < self.chunks.len()
            && self.ends[lo_c] == start
            && *self.chunks[lo_c].values.last().unwrap() != *value
        {
            lo_c += 1;
        }
        let mut hi_c = flat::hi_le(&self.starts, lo_c, end);
        if hi_c > lo_c && self.starts[hi_c - 1] == end && self.chunks[hi_c - 1].values[0] != *value
        {
            hi_c -= 1;
        }
        (lo_c, hi_c)
    }

    pub(super) fn set(&mut self, range: Range<u64>, value: T) {
        if self.chunks.is_empty() {
            self.starts.push(range.start);
            self.ends.push(range.end);
            self.chunks.push(Flat::single(range, value));
            return;
        }
        let last_c = self.chunks.len() - 1;
        if range.start >= self.ends[last_c] {
            flat::set(&mut self.chunks[last_c], range, value);
            self.ends[last_c] = self.chunks[last_c].last_end();
            self.split_if_oversized(last_c);
            return;
        }
        let (lo_c, hi_c) = self.span_for(range.start, range.end, &value);
        if hi_c <= lo_c + 1 {
            let c = if lo_c == hi_c {
                lo_c.min(self.chunks.len() - 1)
            } else {
                lo_c
            };
            flat::set(&mut self.chunks[c], range, value);
            self.starts[c] = self.chunks[c].first_start();
            self.ends[c] = self.chunks[c].last_end();
            self.split_if_oversized(c);
            return;
        }
        let mut merged = std::mem::take(&mut self.chunks[lo_c]);
        merged.append(&mut self.chunks[hi_c - 1]);
        flat::set(&mut merged, range, value);
        self.rebuild_span(lo_c, hi_c, merged);
    }

    pub(super) fn set_disjoint(&mut self, ranges: &[Range<u64>], value: T) {
        let total_ranges = ranges.len();
        if total_ranges == 0 {
            return;
        }
        if self.chunks.is_empty() {
            let mut merged = Flat::with_capacity(total_ranges);
            flat::set_disjoint(&mut merged, ranges, value);
            self.rebuild_span(0, 0, merged);
            return;
        }
        let span_of = |starts: &[u64], ends: &[u64], s: u64, e: u64| -> (usize, usize) {
            let lo = ends.partition_point(|&end| end < s);
            let hi = flat::hi_le(starts, lo, e);
            if lo == hi {
                let c = lo.min(starts.len() - 1);
                (c, c + 1)
            } else {
                (lo, hi)
            }
        };
        let mut value = Some(value);
        let mut i = 0;
        while i < total_ranges {
            if ranges[i].is_empty() {
                i += 1;
                continue;
            }
            if self.chunks.is_empty() {
                let mut rest = Flat::with_capacity(total_ranges - i);
                flat::set_disjoint(&mut rest, &ranges[i..], value.take().unwrap());
                self.rebuild_span(0, 0, rest);
                return;
            }
            let (chunk_lo, mut chunk_hi) =
                span_of(&self.starts, &self.ends, ranges[i].start, ranges[i].end);
            let batch_start = i;
            i += 1;
            if chunk_hi == self.chunks.len() {
                i = total_ranges;
            } else {
                while i < total_ranges {
                    if ranges[i].is_empty() {
                        i += 1;
                        continue;
                    }
                    if ranges[i].start > self.ends[chunk_hi - 1] {
                        break;
                    }
                    let next_end = ranges[i].end;
                    while chunk_hi < self.starts.len() && self.starts[chunk_hi] <= next_end {
                        chunk_hi += 1;
                    }
                    i += 1;
                    if chunk_hi == self.chunks.len() {
                        i = total_ranges;
                        break;
                    }
                }
            }
            let batch = &ranges[batch_start..i];
            let val = if i == total_ranges {
                value.take().unwrap()
            } else {
                value.as_ref().unwrap().clone()
            };
            if chunk_hi == chunk_lo + 1 {
                flat::set_disjoint(&mut self.chunks[chunk_lo], batch, val);
                if self.chunks[chunk_lo].len() > CHUNK_MAX {
                    let ch = std::mem::take(&mut self.chunks[chunk_lo]);
                    self.rebuild_span(chunk_lo, chunk_lo + 1, ch);
                } else if !self.chunks[chunk_lo].is_empty() {
                    self.starts[chunk_lo] = self.chunks[chunk_lo].first_start();
                    self.ends[chunk_lo] = self.chunks[chunk_lo].last_end();
                }
            } else {
                let total: usize = self.chunks[chunk_lo..chunk_hi].iter().map(Flat::len).sum();
                let mut merged = Flat::with_capacity(total + batch.len());
                for ch in &mut self.chunks[chunk_lo..chunk_hi] {
                    merged.append(ch);
                }
                flat::set_disjoint(&mut merged, batch, val);
                self.rebuild_span(chunk_lo, chunk_hi, merged);
            }
        }
    }

    pub(super) fn remove(&mut self, range: Range<u64>) {
        let lo_c = self.ends.partition_point(|&e| e <= range.start);
        let hi_c = flat::hi_lt(&self.starts, lo_c, range.end);
        if lo_c == hi_c {
            return;
        }
        if lo_c + 1 == hi_c {
            flat::remove(&mut self.chunks[lo_c], range);
            if self.chunks[lo_c].is_empty() {
                self.chunks.remove(lo_c);
                self.starts.remove(lo_c);
                self.ends.remove(lo_c);
            } else {
                self.starts[lo_c] = self.chunks[lo_c].first_start();
                self.ends[lo_c] = self.chunks[lo_c].last_end();
                self.split_if_oversized(lo_c);
            }
            return;
        }
        flat::remove(&mut self.chunks[lo_c], range.clone());
        flat::remove(&mut self.chunks[hi_c - 1], range);
        if lo_c + 2 < hi_c {
            self.chunks.drain(lo_c + 1..hi_c - 1);
            self.starts.drain(lo_c + 1..hi_c - 1);
            self.ends.drain(lo_c + 1..hi_c - 1);
        }
        if self.chunks[lo_c + 1].is_empty() {
            self.chunks.remove(lo_c + 1);
            self.starts.remove(lo_c + 1);
            self.ends.remove(lo_c + 1);
        } else {
            self.starts[lo_c + 1] = self.chunks[lo_c + 1].first_start();
            self.ends[lo_c + 1] = self.chunks[lo_c + 1].last_end();
            self.split_if_oversized(lo_c + 1);
        }
        if self.chunks[lo_c].is_empty() {
            self.chunks.remove(lo_c);
            self.starts.remove(lo_c);
            self.ends.remove(lo_c);
        } else {
            self.starts[lo_c] = self.chunks[lo_c].first_start();
            self.ends[lo_c] = self.chunks[lo_c].last_end();
            self.split_if_oversized(lo_c);
        }
    }

    pub(super) fn merge_overlay(&mut self, overlay: Flat<T>, keep: &impl Fn(&T) -> bool) {
        self.merge_overlay_impl(overlay, keep, false);
    }

    pub(super) fn merge_overlay_all(&mut self, overlay: Flat<T>) -> bool {
        self.merge_overlay_impl(overlay, &|_| true, true)
    }

    fn merge_overlay_impl(
        &mut self,
        overlay: Flat<T>,
        keep: &impl Fn(&T) -> bool,
        skip_covered: bool,
    ) -> bool {
        let total_overlay = overlay.len();
        if total_overlay == 0 {
            return false;
        }
        let span_of = |starts: &[u64], ends: &[u64], s: u64, e: u64| -> (usize, usize) {
            let lo = ends.partition_point(|&end| end < s);
            let hi = flat::hi_le(starts, lo, e);
            if lo == hi {
                let c = lo.min(starts.len() - 1);
                (c, c + 1)
            } else {
                (lo, hi)
            }
        };
        let o_starts = overlay.starts;
        let o_ends = overlay.ends;
        let mut o_values = overlay.values.into_iter();
        let mut i = 0;
        let mut changed = false;
        while i < total_overlay {
            if self.chunks.is_empty() {
                let mut rest = Flat::with_capacity(total_overlay - i);
                flat::merge_overlay_iter(&mut rest, &o_starts[i..], &o_ends[i..], o_values, keep);
                self.rebuild_span(0, 0, rest);
                return true;
            }
            let (chunk_lo, mut chunk_hi) =
                span_of(&self.starts, &self.ends, o_starts[i], o_ends[i]);
            let batch_start = i;
            i += 1;
            if chunk_hi == self.chunks.len() {
                i = total_overlay;
            } else {
                while i < total_overlay {
                    if o_starts[i] > self.ends[chunk_hi - 1] {
                        break;
                    }
                    let next_end = o_ends[i];
                    while chunk_hi < self.starts.len() && self.starts[chunk_hi] <= next_end {
                        chunk_hi += 1;
                    }
                    i += 1;
                    if chunk_hi == self.chunks.len() {
                        i = total_overlay;
                        break;
                    }
                }
            }
            let batch_len = i - batch_start;
            if chunk_hi == chunk_lo + 1 {
                if skip_covered
                    && flat::covers_overlay(
                        &self.chunks[chunk_lo],
                        &o_starts[batch_start..i],
                        &o_ends[batch_start..i],
                        &o_values.as_slice()[..batch_len],
                    )
                {
                    for _ in 0..batch_len {
                        let _ = o_values.next();
                    }
                    continue;
                }
                changed = true;
                flat::merge_overlay_iter(
                    &mut self.chunks[chunk_lo],
                    &o_starts[batch_start..i],
                    &o_ends[batch_start..i],
                    o_values.by_ref().take(batch_len),
                    keep,
                );
                if self.chunks[chunk_lo].is_empty() {
                    self.chunks.remove(chunk_lo);
                    self.starts.remove(chunk_lo);
                    self.ends.remove(chunk_lo);
                } else if self.chunks[chunk_lo].len() > CHUNK_MAX {
                    let ch = std::mem::take(&mut self.chunks[chunk_lo]);
                    self.rebuild_span(chunk_lo, chunk_lo + 1, ch);
                } else {
                    self.starts[chunk_lo] = self.chunks[chunk_lo].first_start();
                    self.ends[chunk_lo] = self.chunks[chunk_lo].last_end();
                }
            } else {
                changed = true;
                let cap: usize = self.chunks[chunk_lo..chunk_hi]
                    .iter()
                    .map(Flat::len)
                    .sum::<usize>()
                    + batch_len;
                let mut merged = Flat::with_capacity(cap);
                for ch in &mut self.chunks[chunk_lo..chunk_hi] {
                    merged.append(ch);
                }
                flat::merge_overlay_iter(
                    &mut merged,
                    &o_starts[batch_start..i],
                    &o_ends[batch_start..i],
                    o_values.by_ref().take(batch_len),
                    keep,
                );
                self.rebuild_span(chunk_lo, chunk_hi, merged);
            }
        }
        changed
    }

    pub(super) fn overlapping_chunks(&self, start: u64, end: u64) -> &[Flat<T>] {
        if start >= end || self.chunks.is_empty() {
            return &[];
        }
        let lo = self.ends.partition_point(|&e| e <= start);
        let hi = flat::hi_lt(&self.starts, lo, end);
        &self.chunks[lo..hi]
    }

    pub(super) fn overlaps(&self, range: Range<u64>) -> Overlaps<'_, T> {
        if range.is_empty() || self.chunks.is_empty() {
            return Overlaps {
                chunks: &[],
                cur: flat::Overlaps::empty(range.clone()),
                query: range,
            };
        }
        let lo = self.ends.partition_point(|&e| e <= range.start);
        let hi = flat::hi_lt(&self.starts, lo, range.end);
        if lo == hi {
            return Overlaps {
                chunks: &[],
                cur: flat::Overlaps::empty(range.clone()),
                query: range,
            };
        }
        Overlaps {
            chunks: &self.chunks[lo + 1..hi],
            cur: flat::overlaps(&self.chunks[lo], range.clone()),
            query: range,
        }
    }

    pub(super) fn raw_overlaps(&self, range: Range<u64>) -> RawOverlaps<'_, T> {
        if range.is_empty() || self.chunks.is_empty() {
            return RawOverlaps {
                chunks: &[],
                cur: flat::RawSlice::empty(),
                query_end: range.end,
            };
        }
        let lo = self.ends.partition_point(|&e| e <= range.start);
        let hi = flat::hi_lt(&self.starts, lo, range.end);
        if lo == hi {
            return RawOverlaps {
                chunks: &[],
                cur: flat::RawSlice::empty(),
                query_end: range.end,
            };
        }
        RawOverlaps {
            chunks: &self.chunks[lo + 1..hi],
            cur: flat::overlapping(&self.chunks[lo], range.clone()),
            query_end: range.end,
        }
    }

    pub(super) fn holes<'a>(&'a self, range: &Range<u64>) -> Holes<'a, T> {
        if range.is_empty() || self.chunks.is_empty() {
            return Holes {
                chunks: &[],
                starts: &[],
                ends: &[],
                cursor: range.start,
                end: range.end,
            };
        }
        let lo = self.ends.partition_point(|&e| e <= range.start);
        let hi = flat::hi_lt(&self.starts, lo, range.end);
        if lo == hi {
            return Holes {
                chunks: &[],
                starts: &[],
                ends: &[],
                cursor: range.start,
                end: range.end,
            };
        }
        let (starts, ends) = flat::overlapping_bounds(&self.chunks[lo], range.clone());
        Holes {
            chunks: &self.chunks[lo + 1..hi],
            starts,
            ends,
            cursor: range.start,
            end: range.end,
        }
    }

    pub(super) fn ranges(&self) -> Ranges<'_, T> {
        Ranges {
            chunks: &self.chunks,
            cur: flat::RawSlice::empty(),
        }
    }
}

pub(super) struct Overlaps<'a, T> {
    chunks: &'a [Flat<T>],
    cur: flat::Overlaps<'a, T>,
    query: Range<u64>,
}

impl<'a, T> Iterator for Overlaps<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.cur.next() {
                return Some(item);
            }
            let (ch, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            self.cur = if !rest.is_empty() {
                flat::overlaps_all(ch, self.query.clone())
            } else {
                flat::overlaps_prefix(ch, self.query.clone())
            };
        }
    }
}

impl<T> FusedIterator for Overlaps<'_, T> {}

pub(super) struct RawOverlaps<'a, T> {
    chunks: &'a [Flat<T>],
    cur: flat::RawSlice<'a, T>,
    query_end: u64,
}

impl<'a, T> Iterator for RawOverlaps<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.cur.next() {
                return Some(item);
            }
            let (ch, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            self.cur = if !rest.is_empty() {
                flat::raw_all(ch)
            } else {
                flat::overlapping_prefix(ch, self.query_end)
            };
        }
    }
}

impl<T> FusedIterator for RawOverlaps<'_, T> {}

pub(super) struct Holes<'a, T> {
    chunks: &'a [Flat<T>],
    starts: &'a [u64],
    ends: &'a [u64],
    cursor: u64,
    end: u64,
}

impl<T> Iterator for Holes<'_, T> {
    type Item = Range<u64>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some((&start, s_rest)) = self.starts.split_first() {
                let (&end, e_rest) = self.ends.split_first().unwrap();
                self.starts = s_rest;
                self.ends = e_rest;
                if start > self.cursor {
                    let hole = self.cursor..start.min(self.end);
                    self.cursor = end.min(self.end);
                    if !hole.is_empty() {
                        return Some(hole);
                    }
                } else {
                    self.cursor = self.cursor.max(end).min(self.end);
                }
                continue;
            }
            let Some((ch, rest)) = self.chunks.split_first() else {
                break;
            };
            self.chunks = rest;
            if !rest.is_empty() {
                self.starts = &ch.starts;
                self.ends = &ch.ends;
            } else {
                let hi = flat::hi_lt(&ch.starts, 0, self.end);
                self.starts = &ch.starts[..hi];
                self.ends = &ch.ends[..hi];
            }
        }
        if self.cursor < self.end {
            let hole = self.cursor..self.end;
            self.cursor = self.end;
            return Some(hole);
        }
        None
    }
}

impl<T> FusedIterator for Holes<'_, T> {}

pub(super) struct Ranges<'a, T> {
    chunks: &'a [Flat<T>],
    cur: flat::RawSlice<'a, T>,
}

impl<'a, T> Iterator for Ranges<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.cur.next() {
                return Some(item);
            }
            let (ch, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            self.cur = flat::raw_all(ch);
        }
    }
}

impl<T> FusedIterator for Ranges<'_, T> {}
