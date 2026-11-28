//! Two-level sorted disjoint interval array for large residency overlays.
use super::flat;
use std::{iter::FusedIterator, ops::Range};

const CHUNK_TARGET: usize = 192;
const CHUNK_MAX: usize = 384;

pub(super) struct Chunked<T> {
    ends: Vec<u64>,
    chunks: Vec<Vec<(Range<u64>, T)>>,
}

impl<T: Clone + PartialEq> Chunked<T> {
    pub(super) fn from_sorted_flat(v: Vec<(Range<u64>, T)>) -> Self {
        let mut out = Self {
            ends: Vec::new(),
            chunks: Vec::new(),
        };
        if !v.is_empty() {
            out.rebuild_span(0, 0, v);
        }
        out
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    pub(super) fn len(&self) -> usize {
        self.chunks.iter().map(Vec::len).sum()
    }

    pub(super) fn bounds(&self) -> Option<(u64, u64, usize)> {
        let first = self.chunks.first()?.first()?.0.start;
        let last = *self.ends.last()?;
        Some((first, last, self.len()))
    }

    pub(super) fn at(&self, addr: u64) -> Option<&T> {
        let c = self.ends.partition_point(|&e| e <= addr);
        self.chunks.get(c).and_then(|ch| flat::at(ch, addr))
    }

    pub(super) fn any_overlap(&self, range: &Range<u64>) -> bool {
        let c = self.ends.partition_point(|&e| e <= range.start);
        self.chunks
            .get(c)
            .is_some_and(|ch| flat::any_overlap(ch, range))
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
        for range in ranges {
            while c < self.ends.len() && self.ends[c] <= range.start {
                c += 1;
            }
            let Some(chunk) = self.chunks.get(c) else {
                return false;
            };
            if !flat::covers(chunk, range, value) {
                return false;
            }
        }
        true
    }

    fn split_if_oversized(&mut self, c: usize) {
        if self.chunks[c].len() > CHUNK_MAX {
            let mid = self.chunks[c].len() / 2;
            let right = self.chunks[c].split_off(mid);
            self.ends[c] = self.chunks[c].last().unwrap().0.end;
            self.ends.insert(c + 1, right.last().unwrap().0.end);
            self.chunks.insert(c + 1, right);
        }
    }

    fn rebuild_span(&mut self, lo_c: usize, hi_c: usize, merged: Vec<(Range<u64>, T)>) {
        if merged.is_empty() {
            self.ends.drain(lo_c..hi_c);
            self.chunks.drain(lo_c..hi_c);
            return;
        }
        let n = merged.len();
        let num_chunks = n.div_ceil(CHUNK_TARGET);
        let per = n.div_ceil(num_chunks);
        let mut new_chunks = Vec::with_capacity(num_chunks);
        let mut new_ends = Vec::with_capacity(num_chunks);
        let mut iter = merged.into_iter();
        for _ in 0..num_chunks {
            let ch: Vec<_> = iter.by_ref().take(per).collect();
            new_ends.push(ch.last().unwrap().0.end);
            new_chunks.push(ch);
        }
        self.ends.splice(lo_c..hi_c, new_ends);
        self.chunks.splice(lo_c..hi_c, new_chunks);
    }

    fn span_for(&self, start: u64, end: u64, value: &T) -> (usize, usize) {
        let mut lo_c = self.ends.partition_point(|&e| e < start);
        if lo_c < self.chunks.len()
            && self.ends[lo_c] == start
            && self.chunks[lo_c].last().unwrap().1 != *value
        {
            lo_c += 1;
        }
        let mut hi_c = lo_c + self.chunks[lo_c..].partition_point(|ch| ch[0].0.start <= end);
        if hi_c > lo_c
            && self.chunks[hi_c - 1][0].0.start == end
            && self.chunks[hi_c - 1][0].1 != *value
        {
            hi_c -= 1;
        }
        (lo_c, hi_c)
    }

    pub(super) fn set(&mut self, range: Range<u64>, value: T) {
        if self.chunks.is_empty() {
            self.ends.push(range.end);
            self.chunks.push(vec![(range, value)]);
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
            self.ends[c] = self.chunks[c].last().unwrap().0.end;
            self.split_if_oversized(c);
            return;
        }
        let mut merged = std::mem::take(&mut self.chunks[lo_c]);
        merged.extend(std::mem::take(&mut self.chunks[hi_c - 1]));
        flat::set(&mut merged, range, value);
        self.rebuild_span(lo_c, hi_c, merged);
    }

    pub(super) fn set_disjoint(&mut self, ranges: &[Range<u64>], value: T) {
        let Some(first) = ranges.first() else {
            return;
        };
        if self.covers_disjoint(ranges, &value) {
            return;
        }
        if self.chunks.is_empty() {
            let mut merged = Vec::with_capacity(ranges.len());
            flat::set_disjoint(&mut merged, ranges, value);
            self.rebuild_span(0, 0, merged);
            return;
        }
        let end = ranges.last().unwrap().end;
        let (lo_c, hi_c) = self.span_for(first.start, end, &value);
        if lo_c == hi_c {
            let c = lo_c.min(self.chunks.len() - 1);
            flat::set_disjoint(&mut self.chunks[c], ranges, value);
            if self.chunks[c].len() > CHUNK_MAX {
                let ch = std::mem::take(&mut self.chunks[c]);
                self.rebuild_span(c, c + 1, ch);
            } else {
                self.ends[c] = self.chunks[c].last().unwrap().0.end;
            }
            return;
        }
        let total: usize = self.chunks[lo_c..hi_c].iter().map(Vec::len).sum();
        let mut merged = Vec::with_capacity(total + ranges.len());
        for ch in &mut self.chunks[lo_c..hi_c] {
            merged.append(ch);
        }
        flat::set_disjoint(&mut merged, ranges, value);
        self.rebuild_span(lo_c, hi_c, merged);
    }

    pub(super) fn remove(&mut self, range: Range<u64>) {
        let lo_c = self.ends.partition_point(|&e| e <= range.start);
        let hi_c = lo_c + self.chunks[lo_c..].partition_point(|ch| ch[0].0.start < range.end);
        if lo_c == hi_c {
            return;
        }
        if lo_c + 1 == hi_c {
            flat::remove(&mut self.chunks[lo_c], range);
            if self.chunks[lo_c].is_empty() {
                self.chunks.remove(lo_c);
                self.ends.remove(lo_c);
            } else {
                self.ends[lo_c] = self.chunks[lo_c].last().unwrap().0.end;
                self.split_if_oversized(lo_c);
            }
            return;
        }
        flat::remove(&mut self.chunks[lo_c], range.clone());
        flat::remove(&mut self.chunks[hi_c - 1], range);
        if lo_c + 2 < hi_c {
            self.chunks.drain(lo_c + 1..hi_c - 1);
            self.ends.drain(lo_c + 1..hi_c - 1);
        }
        if self.chunks[lo_c + 1].is_empty() {
            self.chunks.remove(lo_c + 1);
            self.ends.remove(lo_c + 1);
        } else {
            self.ends[lo_c + 1] = self.chunks[lo_c + 1].last().unwrap().0.end;
            self.split_if_oversized(lo_c + 1);
        }
        if self.chunks[lo_c].is_empty() {
            self.chunks.remove(lo_c);
            self.ends.remove(lo_c);
        } else {
            self.ends[lo_c] = self.chunks[lo_c].last().unwrap().0.end;
            self.split_if_oversized(lo_c);
        }
    }

    pub(super) fn overlaps(&self, range: Range<u64>) -> Overlaps<'_, T> {
        if range.is_empty() || self.chunks.is_empty() {
            return Overlaps {
                chunks: &[],
                cur: flat::overlaps(&[], range.clone()),
                query: range,
            };
        }
        let lo = self.ends.partition_point(|&e| e <= range.start);
        let hi = lo + self.chunks[lo..].partition_point(|ch| ch[0].0.start < range.end);
        Overlaps {
            chunks: &self.chunks[lo..hi],
            cur: flat::overlaps(&[], range.clone()),
            query: range,
        }
    }

    pub(super) fn raw_overlaps(&self, range: Range<u64>) -> RawOverlaps<'_, T> {
        if range.is_empty() || self.chunks.is_empty() {
            return RawOverlaps {
                chunks: &[],
                cur: &[],
                query: range,
            };
        }
        let lo = self.ends.partition_point(|&e| e <= range.start);
        let hi = lo + self.chunks[lo..].partition_point(|ch| ch[0].0.start < range.end);
        RawOverlaps {
            chunks: &self.chunks[lo..hi],
            cur: &[],
            query: range,
        }
    }

    pub(super) fn holes<'a>(&'a self, range: &Range<u64>) -> Holes<'a, T> {
        if range.is_empty() {
            return Holes {
                chunks: &[],
                slice: &[],
                cursor: 0,
                end: 0,
            };
        }
        let lo = self.ends.partition_point(|&e| e <= range.start);
        let hi = lo + self.chunks[lo..].partition_point(|ch| ch[0].0.start < range.end);
        Holes {
            chunks: &self.chunks[lo..hi],
            slice: &[],
            cursor: range.start,
            end: range.end,
        }
    }

    pub(super) fn ranges(&self) -> Ranges<'_, T> {
        Ranges {
            chunks: &self.chunks,
            cur: &[],
        }
    }

    pub(super) fn into_ranges(self) -> IntoRanges<T> {
        let mut chunks = self.chunks.into_iter();
        let cur = chunks.next().map(Vec::into_iter);
        IntoRanges { chunks, cur }
    }
}

pub(super) struct Overlaps<'a, T> {
    chunks: &'a [Vec<(Range<u64>, T)>],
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
            self.cur = flat::overlaps(ch, self.query.clone());
        }
    }
}

impl<T> FusedIterator for Overlaps<'_, T> {}

pub(super) struct RawOverlaps<'a, T> {
    chunks: &'a [Vec<(Range<u64>, T)>],
    cur: &'a [(Range<u64>, T)],
    query: Range<u64>,
}

impl<'a, T> Iterator for RawOverlaps<'a, T> {
    type Item = (&'a Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(((r, val), rest)) = self.cur.split_first() {
                self.cur = rest;
                return Some((r, val));
            }
            let (ch, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            self.cur = flat::overlapping(ch, self.query.clone());
        }
    }
}

impl<T> FusedIterator for RawOverlaps<'_, T> {}

pub(super) struct Holes<'a, T> {
    chunks: &'a [Vec<(Range<u64>, T)>],
    slice: &'a [(Range<u64>, T)],
    cursor: u64,
    end: u64,
}

impl<T> Iterator for Holes<'_, T> {
    type Item = Range<u64>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(((stored, _), rest)) = self.slice.split_first() {
                self.slice = rest;
                if stored.start > self.cursor {
                    let hole = self.cursor..stored.start.min(self.end);
                    self.cursor = stored.end.min(self.end);
                    if !hole.is_empty() {
                        return Some(hole);
                    }
                } else {
                    self.cursor = self.cursor.max(stored.end).min(self.end);
                }
                continue;
            }
            let Some((ch, rest)) = self.chunks.split_first() else {
                break;
            };
            self.chunks = rest;
            self.slice = flat::overlapping(ch, self.cursor..self.end);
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
    chunks: &'a [Vec<(Range<u64>, T)>],
    cur: &'a [(Range<u64>, T)],
}

impl<'a, T> Iterator for Ranges<'a, T> {
    type Item = (&'a Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(((r, val), rest)) = self.cur.split_first() {
                self.cur = rest;
                return Some((r, val));
            }
            let (ch, rest) = self.chunks.split_first()?;
            self.chunks = rest;
            self.cur = ch;
        }
    }
}

impl<T> FusedIterator for Ranges<'_, T> {}

pub(super) struct IntoRanges<T> {
    chunks: std::vec::IntoIter<Vec<(Range<u64>, T)>>,
    cur: Option<std::vec::IntoIter<(Range<u64>, T)>>,
}

impl<T> Iterator for IntoRanges<T> {
    type Item = (Range<u64>, T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(cur) = &mut self.cur
                && let Some(item) = cur.next()
            {
                return Some(item);
            }
            self.cur = Some(self.chunks.next()?.into_iter());
        }
    }
}

impl<T> FusedIterator for IntoRanges<T> {}
