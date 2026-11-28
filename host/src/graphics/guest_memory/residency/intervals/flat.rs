//! L1-resident sorted disjoint interval vector for small per-cut overlays.
use std::{
    iter::FusedIterator,
    ops::Range,
};

pub(super) fn at<T>(v: &[(Range<u64>, T)], addr: u64) -> Option<&T> {
    let idx = v.partition_point(|(r, _)| r.end <= addr);
    v.get(idx)
        .filter(|(r, _)| r.start <= addr)
        .map(|(_, val)| val)
}

pub(super) fn any_overlap<T>(v: &[(Range<u64>, T)], range: &Range<u64>) -> bool {
    let idx = v.partition_point(|(r, _)| r.end <= range.start);
    v.get(idx).is_some_and(|(r, _)| r.start < range.end)
}

pub(super) fn covers<T: PartialEq>(v: &[(Range<u64>, T)], range: &Range<u64>, value: &T) -> bool {
    let idx = v.partition_point(|(r, _)| r.end <= range.start);
    v.get(idx)
        .is_some_and(|(r, old)| r.start <= range.start && r.end >= range.end && old == value)
}

pub(super) fn overlaps<'a, T>(v: &'a [(Range<u64>, T)], range: Range<u64>) -> Overlaps<'a, T> {
    if range.is_empty() || v.is_empty() {
        return Overlaps {
            slice: &[],
            query: range,
        };
    }
    let lo = v.partition_point(|(r, _)| r.end <= range.start);
    let hi = lo + v[lo..].partition_point(|(r, _)| r.start < range.end);
    Overlaps {
        slice: &v[lo..hi],
        query: range,
    }
}

pub(super) fn holes<'a, T>(v: &'a [(Range<u64>, T)], range: &Range<u64>) -> Holes<'a, T> {
    if range.is_empty() {
        return Holes {
            slice: &[],
            cursor: 0,
            end: 0,
        };
    }
    let lo = v.partition_point(|(r, _)| r.end <= range.start);
    let hi = lo + v[lo..].partition_point(|(r, _)| r.start < range.end);
    Holes {
        slice: &v[lo..hi],
        cursor: range.start,
        end: range.end,
    }
}

pub(super) fn overlapping<'a, T>(
    v: &'a [(Range<u64>, T)],
    envelope: Range<u64>,
) -> &'a [(Range<u64>, T)] {
    if envelope.is_empty() || v.is_empty() {
        return &[];
    }
    let lo = v.partition_point(|(r, _)| r.end <= envelope.start);
    let hi = lo + v[lo..].partition_point(|(r, _)| r.start < envelope.end);
    &v[lo..hi]
}

pub(super) fn covers_disjoint<T: PartialEq>(
    v: &[(Range<u64>, T)],
    ranges: &[Range<u64>],
    value: &T,
) -> bool {
    let Some(first) = ranges.first() else {
        return true;
    };
    let end = ranges.last().unwrap().end;
    let mut existing = overlapping(v, first.start..end).iter().peekable();
    for range in ranges {
        while existing.next_if(|(old, _)| old.end <= range.start).is_some() {}
        if !existing.peek().is_some_and(|(old, owner)| {
            old.start <= range.start && range.end <= old.end && owner == value
        }) {
            return false;
        }
    }
    true
}

#[inline]
fn push_coalesced<T: PartialEq>(out: &mut Vec<(Range<u64>, T)>, range: Range<u64>, val: T) {
    if range.is_empty() {
        return;
    }
    if let Some((last_range, last_val)) = out.last_mut()
        && last_range.end == range.start
        && *last_val == val
    {
        last_range.end = range.end;
    } else {
        out.push((range, val));
    }
}

pub(super) fn set_disjoint<T: Clone + PartialEq>(
    v: &mut Vec<(Range<u64>, T)>,
    ranges: &[Range<u64>],
    value: T,
) {
    if ranges.is_empty() {
        return;
    }
    if v.is_empty() {
        let mut i = 0;
        while i < ranges.len() {
            let mut inc = ranges[i].clone();
            i += 1;
            while i < ranges.len() && ranges[i].start == inc.end {
                inc.end = ranges[i].end;
                i += 1;
            }
            if inc.is_empty() {
                continue;
            }
            if i == ranges.len() {
                push_coalesced(v, inc, value);
                return;
            }
            push_coalesced(v, inc, value.clone());
        }
        return;
    }
    let old = std::mem::take(v);
    let mut out = Vec::with_capacity(old.len() + ranges.len());
    let mut old_iter = old.into_iter();
    let mut cur_old = old_iter.next();
    let mut i = 0;
    while i < ranges.len() {
        let mut inc = ranges[i].clone();
        i += 1;
        while i < ranges.len() && ranges[i].start == inc.end {
            inc.end = ranges[i].end;
            i += 1;
        }
        if inc.is_empty() {
            continue;
        }
        while let Some(old_entry) = cur_old.as_mut() {
            if old_entry.0.end <= inc.start {
                let finished = cur_old.take().unwrap();
                push_coalesced(&mut out, finished.0, finished.1);
                cur_old = old_iter.next();
            } else if old_entry.0.start < inc.start {
                if old_entry.0.end <= inc.end {
                    let mut finished = cur_old.take().unwrap();
                    finished.0.end = inc.start;
                    push_coalesced(&mut out, finished.0, finished.1);
                    cur_old = old_iter.next();
                } else {
                    push_coalesced(
                        &mut out,
                        old_entry.0.start..inc.start,
                        old_entry.1.clone(),
                    );
                    old_entry.0.start = inc.end;
                    break;
                }
            } else {
                break;
            }
        }
        push_coalesced(&mut out, inc.clone(), value.clone());
        while let Some(old_entry) = cur_old.as_mut() {
            if old_entry.0.end <= inc.end {
                cur_old = old_iter.next();
            } else {
                if old_entry.0.start < inc.end {
                    old_entry.0.start = inc.end;
                }
                break;
            }
        }
    }
    if let Some(rem) = cur_old {
        push_coalesced(&mut out, rem.0, rem.1);
    }
    for rem in old_iter {
        push_coalesced(&mut out, rem.0, rem.1);
    }
    *v = out;
}

pub(super) fn set<T: Clone + PartialEq>(
    v: &mut Vec<(Range<u64>, T)>,
    range: Range<u64>,
    value: T,
) {
    let mut lo = v.partition_point(|(r, _)| r.end < range.start);
    let mut hi = lo + v[lo..].partition_point(|(r, _)| r.start <= range.end);
    if lo < hi && v[lo].0.end == range.start && v[lo].1 != value {
        lo += 1;
    }
    if lo < hi && v[hi - 1].0.start == range.end && v[hi - 1].1 != value {
        hi -= 1;
    }
    if lo == hi {
        v.insert(lo, (range, value));
        return;
    }
    let mut merged = range;
    let left = if v[lo].0.start < merged.start {
        if v[lo].1 == value {
            merged.start = v[lo].0.start;
            None
        } else {
            Some((v[lo].0.start..merged.start, v[lo].1.clone()))
        }
    } else {
        None
    };
    let right = if v[hi - 1].0.end > merged.end {
        if v[hi - 1].1 == value {
            merged.end = v[hi - 1].0.end;
            None
        } else {
            Some((merged.end..v[hi - 1].0.end, v[hi - 1].1.clone()))
        }
    } else {
        None
    };
    let items = [left, Some((merged, value)), right];
    v.splice(lo..hi, items.into_iter().flatten());
}

pub(super) fn remove<T: Clone>(v: &mut Vec<(Range<u64>, T)>, range: Range<u64>) {
    let mut lo = v.partition_point(|(r, _)| r.end <= range.start);
    let mut hi = lo + v[lo..].partition_point(|(r, _)| r.start < range.end);
    if lo == hi {
        return;
    }
    if lo + 1 == hi && v[lo].0.start < range.start && v[lo].0.end > range.end {
        let right = (range.end..v[lo].0.end, v[lo].1.clone());
        v[lo].0.end = range.start;
        v.insert(lo + 1, right);
        return;
    }
    if v[lo].0.start < range.start {
        v[lo].0.end = range.start;
        lo += 1;
    }
    if lo < hi && v[hi - 1].0.end > range.end {
        v[hi - 1].0.start = range.end;
        hi -= 1;
    }
    if lo < hi {
        v.drain(lo..hi);
    }
}

pub(super) struct Overlaps<'a, T> {
    slice: &'a [(Range<u64>, T)],
    query: Range<u64>,
}

impl<'a, T> Iterator for Overlaps<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let ((stored, val), rest) = self.slice.split_first()?;
        self.slice = rest;
        let part = stored.start.max(self.query.start)..stored.end.min(self.query.end);
        Some((part, val))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.slice.len(), Some(self.slice.len()))
    }
}

impl<T> FusedIterator for Overlaps<'_, T> {}

pub(super) struct Holes<'a, T> {
    slice: &'a [(Range<u64>, T)],
    cursor: u64,
    end: u64,
}

impl<T> Iterator for Holes<'_, T> {
    type Item = Range<u64>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(((stored, _), rest)) = self.slice.split_first() {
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
