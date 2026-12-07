//! L1-resident SoA sorted disjoint interval vectors for small per-cut overlays.
use std::{iter::FusedIterator, ops::Range};

pub(super) struct Flat<T> {
    pub(super) starts: Vec<u64>,
    pub(super) ends: Vec<u64>,
    pub(super) values: Vec<T>,
}

impl<T> Default for Flat<T> {
    fn default() -> Self {
        Self {
            starts: Vec::new(),
            ends: Vec::new(),
            values: Vec::new(),
        }
    }
}

impl<T> Flat<T> {
    pub(super) fn with_capacity(cap: usize) -> Self {
        Self {
            starts: Vec::with_capacity(cap),
            ends: Vec::with_capacity(cap),
            values: Vec::with_capacity(cap),
        }
    }

    pub(super) fn single(range: Range<u64>, value: T) -> Self {
        Self {
            starts: vec![range.start],
            ends: vec![range.end],
            values: vec![value],
        }
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }

    #[inline]
    pub(super) fn len(&self) -> usize {
        self.starts.len()
    }

    #[inline]
    pub(super) fn first_start(&self) -> u64 {
        self.starts[0]
    }

    #[inline]
    pub(super) fn last_end(&self) -> u64 {
        *self.ends.last().unwrap()
    }

    pub(super) fn replace_range_moved(&mut self, lo: usize, hi: usize, mid: Self) {
        // `self.values[lo..hi]` was already drained by the caller.
        if mid.starts.len() == hi - lo {
            self.starts[lo..hi].copy_from_slice(&mid.starts);
            self.ends[lo..hi].copy_from_slice(&mid.ends);
        } else {
            self.starts.splice(lo..hi, mid.starts);
            self.ends.splice(lo..hi, mid.ends);
        }
        self.values.splice(lo..lo, mid.values);
    }

    pub(super) fn clear(&mut self) {
        self.starts.clear();
        self.ends.clear();
        self.values.clear();
    }

    pub(super) fn split_off(&mut self, mid: usize) -> Self {
        Self {
            starts: self.starts.split_off(mid),
            ends: self.ends.split_off(mid),
            values: self.values.split_off(mid),
        }
    }

    pub(super) fn append(&mut self, other: &mut Self) {
        self.starts.append(&mut other.starts);
        self.ends.append(&mut other.ends);
        self.values.append(&mut other.values);
    }
}

/// Linear-first probe (`lo..lo+4`), then gallop + binary search for the first
/// index `>= lo` where `starts[i] >= limit`.
#[inline]
pub(super) fn hi_lt(starts: &[u64], lo: usize, limit: u64) -> usize {
    let n = starts.len();
    let mut i = lo;
    let probe_end = (lo + 4).min(n);
    while i < probe_end {
        if starts[i] >= limit {
            return i;
        }
        i += 1;
    }
    if i == n {
        return n;
    }
    let mut step = 4usize;
    while i + step < n && starts[i + step] < limit {
        i += step;
        step <<= 1;
    }
    let hi_bound = (i + step).min(n);
    i + starts[i..hi_bound].partition_point(|&s| s < limit)
}

/// Linear-first probe (`lo..lo+4`), then gallop + binary search for the first
/// index `>= lo` where `starts[i] > limit`.
#[inline]
pub(super) fn hi_le(starts: &[u64], lo: usize, limit: u64) -> usize {
    let n = starts.len();
    let mut i = lo;
    let probe_end = (lo + 4).min(n);
    while i < probe_end {
        if starts[i] > limit {
            return i;
        }
        i += 1;
    }
    if i == n {
        return n;
    }
    let mut step = 4usize;
    while i + step < n && starts[i + step] <= limit {
        i += step;
        step <<= 1;
    }
    let hi_bound = (i + step).min(n);
    i + starts[i..hi_bound].partition_point(|&s| s <= limit)
}

pub(super) fn at<T>(v: &Flat<T>, addr: u64) -> Option<&T> {
    let idx = v.ends.partition_point(|&e| e <= addr);
    (idx < v.starts.len() && v.starts[idx] <= addr).then(|| &v.values[idx])
}

pub(super) fn at_covering<'a, T>(
    v: &'a Flat<T>,
    range: &Range<u64>,
) -> Option<(Range<u64>, &'a T)> {
    let idx = v.ends.partition_point(|&e| e <= range.start);
    if idx < v.starts.len() && v.starts[idx] <= range.start && v.ends[idx] >= range.end {
        Some((v.starts[idx]..v.ends[idx], &v.values[idx]))
    } else {
        None
    }
}

pub(super) fn at_covering_or_hole<'a, T>(
    v: &'a Flat<T>,
    range: &Range<u64>,
    prev_bound: u64,
    next_bound: u64,
) -> super::CoveringSpan<'a, T> {
    let idx = v.ends.partition_point(|&e| e <= range.start);
    if idx < v.starts.len() {
        if v.starts[idx] <= range.start && v.ends[idx] >= range.end {
            super::CoveringSpan::Covered(v.starts[idx]..v.ends[idx], &v.values[idx])
        } else if v.starts[idx] >= range.end {
            let lo = if idx > 0 { v.ends[idx - 1] } else { prev_bound };
            super::CoveringSpan::Hole(lo..v.starts[idx])
        } else {
            super::CoveringSpan::Partial
        }
    } else {
        let lo = v.ends.last().copied().unwrap_or(prev_bound);
        super::CoveringSpan::Hole(lo..next_bound)
    }
}

pub(super) fn any_overlap<T>(v: &Flat<T>, range: &Range<u64>) -> bool {
    let idx = v.ends.partition_point(|&e| e <= range.start);
    idx < v.starts.len() && v.starts[idx] < range.end
}

pub(super) fn probe_covering<'a, T>(v: &'a Flat<T>, range: &Range<u64>) -> super::Covering<'a, T> {
    let idx = v.ends.partition_point(|&e| e <= range.start);
    if idx >= v.starts.len() || v.starts[idx] >= range.end {
        super::Covering::Disjoint
    } else if v.starts[idx] <= range.start && v.ends[idx] >= range.end {
        super::Covering::Covered(&v.values[idx])
    } else {
        super::Covering::Partial
    }
}

pub(super) fn covers<T: PartialEq>(v: &Flat<T>, range: &Range<u64>, value: &T) -> bool {
    let idx = v.ends.partition_point(|&e| e <= range.start);
    idx < v.starts.len()
        && v.starts[idx] <= range.start
        && v.ends[idx] >= range.end
        && v.values[idx] == *value
}

pub(super) fn overlaps<'a, T>(v: &'a Flat<T>, range: Range<u64>) -> Overlaps<'a, T> {
    if range.is_empty() || v.is_empty() {
        return Overlaps::empty(range);
    }
    let lo = v.ends.partition_point(|&e| e <= range.start);
    let hi = hi_lt(&v.starts, lo, range.end);
    Overlaps {
        starts: &v.starts[lo..hi],
        ends: &v.ends[lo..hi],
        values: &v.values[lo..hi],
        query: range,
    }
}

pub(super) fn overlaps_all<'a, T>(v: &'a Flat<T>, query: Range<u64>) -> Overlaps<'a, T> {
    Overlaps {
        starts: &v.starts,
        ends: &v.ends,
        values: &v.values,
        query,
    }
}

pub(super) fn overlaps_prefix<'a, T>(v: &'a Flat<T>, query: Range<u64>) -> Overlaps<'a, T> {
    let hi = hi_lt(&v.starts, 0, query.end);
    Overlaps {
        starts: &v.starts[..hi],
        ends: &v.ends[..hi],
        values: &v.values[..hi],
        query,
    }
}

pub(super) fn holes<'a, T>(v: &'a Flat<T>, range: &Range<u64>) -> Holes<'a> {
    if range.is_empty() || v.is_empty() {
        return Holes {
            starts: &[],
            ends: &[],
            cursor: range.start,
            end: range.end,
        };
    }
    let lo = v.ends.partition_point(|&e| e <= range.start);
    let hi = hi_lt(&v.starts, lo, range.end);
    Holes {
        starts: &v.starts[lo..hi],
        ends: &v.ends[lo..hi],
        cursor: range.start,
        end: range.end,
    }
}

pub(super) fn overlapping<'a, T>(v: &'a Flat<T>, envelope: Range<u64>) -> RawSlice<'a, T> {
    if envelope.is_empty() || v.is_empty() {
        return RawSlice::empty();
    }
    let lo = v.ends.partition_point(|&e| e <= envelope.start);
    let hi = hi_lt(&v.starts, lo, envelope.end);
    RawSlice {
        starts: &v.starts[lo..hi],
        ends: &v.ends[lo..hi],
        values: &v.values[lo..hi],
    }
}

pub(super) fn raw_all<'a, T>(v: &'a Flat<T>) -> RawSlice<'a, T> {
    RawSlice {
        starts: &v.starts,
        ends: &v.ends,
        values: &v.values,
    }
}

pub(super) fn overlapping_prefix<'a, T>(v: &'a Flat<T>, end: u64) -> RawSlice<'a, T> {
    let hi = hi_lt(&v.starts, 0, end);
    RawSlice {
        starts: &v.starts[..hi],
        ends: &v.ends[..hi],
        values: &v.values[..hi],
    }
}

pub(super) fn overlapping_bounds<'a, T>(
    v: &'a Flat<T>,
    envelope: Range<u64>,
) -> (&'a [u64], &'a [u64]) {
    if envelope.is_empty() || v.is_empty() {
        return (&[], &[]);
    }
    let lo = v.ends.partition_point(|&e| e <= envelope.start);
    let hi = hi_lt(&v.starts, lo, envelope.end);
    (&v.starts[lo..hi], &v.ends[lo..hi])
}

pub(super) fn covers_disjoint_cursor<T: PartialEq>(
    v: &Flat<T>,
    ranges: &[Range<u64>],
    value: &T,
    cur: &mut usize,
) -> bool {
    let n = v.starts.len();
    for range in ranges {
        if *cur < n && v.ends[*cur] <= range.start {
            // Linear-first probe, then gallop/binary search within the remaining slice.
            let probe_end = (*cur + 4).min(n);
            while *cur < probe_end && v.ends[*cur] <= range.start {
                *cur += 1;
            }
            if *cur < n && v.ends[*cur] <= range.start {
                let mut step = 4usize;
                while *cur + step < n && v.ends[*cur + step] <= range.start {
                    *cur += step;
                    step <<= 1;
                }
                let hi = (*cur + step).min(n);
                *cur += v.ends[*cur..hi].partition_point(|&e| e <= range.start);
            }
        }
        if *cur >= n
            || v.starts[*cur] > range.start
            || range.end > v.ends[*cur]
            || v.values[*cur] != *value
        {
            return false;
        }
    }
    true
}

pub(super) fn covers_overlay<T: PartialEq>(
    base: &Flat<T>,
    o_starts: &[u64],
    o_ends: &[u64],
    o_values: &[T],
) -> bool {
    let n = base.starts.len();
    if o_starts.is_empty() {
        return true;
    }
    if n == 0 {
        return o_starts.iter().zip(o_ends).all(|(&s, &e)| s >= e);
    }
    let mut cur = base.ends.partition_point(|&e| e <= o_starts[0]);
    for ((&is, &ie), iv) in o_starts.iter().zip(o_ends).zip(o_values) {
        if is >= ie {
            continue;
        }
        if cur < n && base.ends[cur] <= is {
            let probe_end = (cur + 4).min(n);
            while cur < probe_end && base.ends[cur] <= is {
                cur += 1;
            }
            if cur < n && base.ends[cur] <= is {
                let mut step = 4usize;
                while cur + step < n && base.ends[cur + step] <= is {
                    cur += step;
                    step <<= 1;
                }
                let hi = (cur + step).min(n);
                cur += base.ends[cur..hi].partition_point(|&e| e <= is);
            }
        }
        if cur >= n || base.starts[cur] > is || ie > base.ends[cur] || base.values[cur] != *iv {
            return false;
        }
    }
    true
}

pub(super) fn covers_disjoint<T: PartialEq>(v: &Flat<T>, ranges: &[Range<u64>], value: &T) -> bool {
    let Some(first) = ranges.first() else {
        return true;
    };
    let mut cur = v.ends.partition_point(|&e| e <= first.start);
    covers_disjoint_cursor(v, ranges, value, &mut cur)
}

#[inline]
pub(super) fn push_coalesced<T: PartialEq>(out: &mut Flat<T>, range: Range<u64>, val: T) {
    if range.is_empty() {
        return;
    }
    if let Some(last_end) = out.ends.last_mut()
        && *last_end == range.start
        && *out.values.last().unwrap() == val
    {
        *last_end = range.end;
    } else {
        out.starts.push(range.start);
        out.ends.push(range.end);
        out.values.push(val);
    }
}

pub(super) fn set_disjoint<T: Clone + PartialEq>(v: &mut Flat<T>, ranges: &[Range<u64>], value: T) {
    if ranges.is_empty() {
        return;
    }
    let first_start = ranges[0].start;
    if v.is_empty() || first_start >= v.last_end() {
        if v.is_empty() {
            v.starts.reserve(ranges.len());
            v.ends.reserve(ranges.len());
            v.values.reserve(ranges.len());
        }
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
    let last_end = ranges.last().unwrap().end;
    if ranges.windows(2).all(|w| w[0].end == w[1].start) {
        if first_start < last_end {
            set(v, first_start..last_end, value);
        }
        return;
    }
    // Small-batch in-place update: avoid reallocating 3 SoA Vecs and copying
    // the entire Flat when inserting only a few disjoint intervals.
    if ranges.len() <= 4 {
        for (i, r) in ranges.iter().enumerate() {
            if r.is_empty() {
                continue;
            }
            if i + 1 == ranges.len() {
                set(v, r.clone(), value);
                return;
            }
            set(v, r.clone(), value.clone());
        }
        return;
    }
    let lo = v.ends.partition_point(|&e| e < first_start);
    let hi = hi_le(&v.starts, lo, last_end);
    if lo == 0 && hi == v.starts.len() {
        let old = std::mem::take(v);
        let mut out = Flat::with_capacity(old.len() + ranges.len());
        let mut old_vals = old.values.into_iter();
        merge_disjoint_into(
            &old.starts,
            &old.ends,
            &mut old_vals,
            ranges,
            value,
            &mut out,
        );
        *v = out;
        return;
    }
    let mut out = Flat::with_capacity((hi - lo) + ranges.len());
    {
        let old_starts = &v.starts[lo..hi];
        let old_ends = &v.ends[lo..hi];
        let mut old_vals = v.values.drain(lo..hi);
        merge_disjoint_into(old_starts, old_ends, &mut old_vals, ranges, value, &mut out);
    }
    v.replace_range_moved(lo, hi, out);
}

fn merge_disjoint_into<T: Clone + PartialEq>(
    old_starts: &[u64],
    old_ends: &[u64],
    old_vals: &mut impl Iterator<Item = T>,
    ranges: &[Range<u64>],
    value: T,
    out: &mut Flat<T>,
) {
    let old_len = old_starts.len();
    let mut mid_idx = 0usize;
    let mut cur_old: Option<(Range<u64>, T)> = if mid_idx < old_len {
        let r = old_starts[mid_idx]..old_ends[mid_idx];
        mid_idx += 1;
        Some((r, old_vals.next().unwrap()))
    } else {
        None
    };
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
                let (r, val) = cur_old.take().unwrap();
                push_coalesced(out, r, val);
                cur_old = if mid_idx < old_len {
                    let r = old_starts[mid_idx]..old_ends[mid_idx];
                    mid_idx += 1;
                    Some((r, old_vals.next().unwrap()))
                } else {
                    None
                };
            } else if old_entry.0.start < inc.start {
                if old_entry.0.end <= inc.end {
                    let (mut r, val) = cur_old.take().unwrap();
                    r.end = inc.start;
                    push_coalesced(out, r, val);
                    cur_old = if mid_idx < old_len {
                        let r = old_starts[mid_idx]..old_ends[mid_idx];
                        mid_idx += 1;
                        Some((r, old_vals.next().unwrap()))
                    } else {
                        None
                    };
                } else {
                    push_coalesced(out, old_entry.0.start..inc.start, old_entry.1.clone());
                    old_entry.0.start = inc.end;
                    break;
                }
            } else {
                break;
            }
        }
        let inc_end = inc.end;
        push_coalesced(out, inc, value.clone());
        while let Some(old_entry) = cur_old.as_mut() {
            if old_entry.0.end <= inc_end {
                cur_old = if mid_idx < old_len {
                    let r = old_starts[mid_idx]..old_ends[mid_idx];
                    mid_idx += 1;
                    Some((r, old_vals.next().unwrap()))
                } else {
                    None
                };
            } else {
                if old_entry.0.start < inc_end {
                    old_entry.0.start = inc_end;
                }
                break;
            }
        }
    }
    if let Some((r, val)) = cur_old {
        push_coalesced(out, r, val);
    }
    while mid_idx < old_len {
        let r = old_starts[mid_idx]..old_ends[mid_idx];
        mid_idx += 1;
        push_coalesced(out, r, old_vals.next().unwrap());
    }
}

#[inline]
fn insert_two<U>(v: &mut Vec<U>, at: usize, a: U, b: U) {
    let old_len = v.len();
    v.reserve(2);
    v.push(a);
    v.push(b);
    v[at..old_len + 2].rotate_right(2);
}

pub(super) fn set<T: Clone + PartialEq>(v: &mut Flat<T>, range: Range<u64>, value: T) {
    if v.is_empty() {
        v.starts.push(range.start);
        v.ends.push(range.end);
        v.values.push(value);
        return;
    }
    let last = v.starts.len() - 1;
    if range.start >= v.ends[last] {
        if range.start == v.ends[last] && v.values[last] == value {
            v.ends[last] = range.end;
        } else {
            v.starts.push(range.start);
            v.ends.push(range.end);
            v.values.push(value);
        }
        return;
    }
    let mut lo = v.ends.partition_point(|&e| e < range.start);
    if lo < v.starts.len()
        && v.starts[lo] <= range.start
        && v.ends[lo] >= range.end
        && v.values[lo] == value
    {
        return;
    }
    let mut hi = hi_le(&v.starts, lo, range.end);
    if lo < hi && v.ends[lo] == range.start && v.values[lo] != value {
        lo += 1;
    }
    if lo < hi && v.starts[hi - 1] == range.end && v.values[hi - 1] != value {
        hi -= 1;
    }
    if lo == hi {
        v.starts.insert(lo, range.start);
        v.ends.insert(lo, range.end);
        v.values.insert(lo, value);
        return;
    }
    let mut merged = range;
    if v.starts[lo] < merged.start && v.values[lo] == value {
        merged.start = v.starts[lo];
    }
    if v.ends[hi - 1] > merged.end && v.values[hi - 1] == value {
        merged.end = v.ends[hi - 1];
    }
    // Single existing interval split into three: left, merged, right.
    if lo + 1 == hi && v.starts[lo] < merged.start && v.ends[lo] > merged.end {
        let right_end = v.ends[lo];
        let right_val = v.values[lo].clone();
        v.ends[lo] = merged.start;
        insert_two(&mut v.starts, lo + 1, merged.start, merged.end);
        insert_two(&mut v.ends, lo + 1, merged.end, right_end);
        insert_two(&mut v.values, lo + 1, value, right_val);
        return;
    }
    if v.starts[lo] < merged.start {
        v.ends[lo] = merged.start;
        lo += 1;
    }
    if lo < hi && v.ends[hi - 1] > merged.end {
        v.starts[hi - 1] = merged.end;
        hi -= 1;
    }
    if lo == hi {
        v.starts.insert(lo, merged.start);
        v.ends.insert(lo, merged.end);
        v.values.insert(lo, value);
        return;
    }
    v.starts[lo] = merged.start;
    v.ends[lo] = merged.end;
    v.values[lo] = value;
    if lo + 1 < hi {
        v.starts.drain(lo + 1..hi);
        v.ends.drain(lo + 1..hi);
        v.values.drain(lo + 1..hi);
    }
}

pub(super) fn remove<T: Clone>(v: &mut Flat<T>, range: Range<u64>) {
    let mut lo = v.ends.partition_point(|&e| e <= range.start);
    let mut hi = hi_lt(&v.starts, lo, range.end);
    if lo == hi {
        return;
    }
    if lo + 1 == hi && v.starts[lo] < range.start && v.ends[lo] > range.end {
        let right_end = v.ends[lo];
        let right_val = v.values[lo].clone();
        v.ends[lo] = range.start;
        v.starts.insert(lo + 1, range.end);
        v.ends.insert(lo + 1, right_end);
        v.values.insert(lo + 1, right_val);
        return;
    }
    if v.starts[lo] < range.start {
        v.ends[lo] = range.start;
        lo += 1;
    }
    if lo < hi && v.ends[hi - 1] > range.end {
        v.starts[hi - 1] = range.end;
        hi -= 1;
    }
    if lo < hi {
        v.starts.drain(lo..hi);
        v.ends.drain(lo..hi);
        v.values.drain(lo..hi);
    }
}

pub(super) fn merge_overlay<T: Clone + PartialEq>(
    base: &mut Flat<T>,
    overlay: Flat<T>,
    keep: &impl Fn(&T) -> bool,
) {
    if overlay.is_empty() {
        return;
    }
    merge_overlay_iter(
        base,
        &overlay.starts,
        &overlay.ends,
        overlay.values.into_iter(),
        keep,
    );
}

pub(super) fn merge_overlay_iter<T: Clone + PartialEq>(
    base: &mut Flat<T>,
    o_starts: &[u64],
    o_ends: &[u64],
    mut o_values: impl Iterator<Item = T>,
    keep: &impl Fn(&T) -> bool,
) {
    if o_starts.is_empty() {
        return;
    }
    if base.is_empty() || o_starts[0] >= base.last_end() {
        if base.is_empty() {
            base.starts.reserve(o_starts.len());
            base.ends.reserve(o_starts.len());
            base.values.reserve(o_starts.len());
        }
        for ((&is, &ie), iv) in o_starts.iter().zip(o_ends).zip(o_values) {
            if keep(&iv) && is < ie {
                push_coalesced(base, is..ie, iv);
            }
        }
        return;
    }
    if o_starts.len() == 1 {
        let is = o_starts[0];
        let ie = o_ends[0];
        let iv = o_values.next().unwrap();
        let kept = keep(&iv);
        if is < ie {
            if kept {
                set(base, is..ie, iv);
            } else {
                remove(base, is..ie);
            }
        }
        return;
    }
    if o_starts.len() <= 8 && base.len() > 16 {
        for ((&is, &ie), iv) in o_starts.iter().zip(o_ends).zip(o_values) {
            let kept = keep(&iv);
            if is < ie {
                if kept {
                    set(base, is..ie, iv);
                } else {
                    remove(base, is..ie);
                }
            }
        }
        return;
    }
    let first_start = o_starts[0];
    let last_end = *o_ends.last().unwrap();
    let lo = base.ends.partition_point(|&e| e < first_start);
    let hi = hi_le(&base.starts, lo, last_end);
    if lo == 0 && hi == base.starts.len() {
        let old = std::mem::take(base);
        let mut out = Flat::with_capacity(old.len() + o_starts.len());
        let mut old_vals = old.values.into_iter();
        merge_overlay_into(
            &old.starts,
            &old.ends,
            &mut old_vals,
            o_starts,
            o_ends,
            o_values,
            keep,
            &mut out,
        );
        *base = out;
        return;
    }
    let mut out = Flat::with_capacity((hi - lo) + o_starts.len());
    {
        let old_starts = &base.starts[lo..hi];
        let old_ends = &base.ends[lo..hi];
        let mut old_vals = base.values.drain(lo..hi);
        merge_overlay_into(
            old_starts,
            old_ends,
            &mut old_vals,
            o_starts,
            o_ends,
            o_values,
            keep,
            &mut out,
        );
    }
    base.replace_range_moved(lo, hi, out);
}

#[allow(clippy::too_many_arguments)]
fn merge_overlay_into<T: Clone + PartialEq>(
    old_starts: &[u64],
    old_ends: &[u64],
    old_vals: &mut impl Iterator<Item = T>,
    o_starts: &[u64],
    o_ends: &[u64],
    o_values: impl Iterator<Item = T>,
    keep: &impl Fn(&T) -> bool,
    out: &mut Flat<T>,
) {
    let old_len = old_starts.len();
    let mut mid_idx = 0usize;
    let mut cur_old: Option<(Range<u64>, T)> = if mid_idx < old_len {
        let r = old_starts[mid_idx]..old_ends[mid_idx];
        mid_idx += 1;
        Some((r, old_vals.next().unwrap()))
    } else {
        None
    };
    for ((&is, &ie), iv) in o_starts.iter().zip(o_ends).zip(o_values) {
        if is >= ie {
            let _ = keep(&iv);
            continue;
        }
        while let Some(old_entry) = cur_old.as_mut() {
            if old_entry.0.end <= is {
                let (r, val) = cur_old.take().unwrap();
                push_coalesced(out, r, val);
                cur_old = if mid_idx < old_len {
                    let r = old_starts[mid_idx]..old_ends[mid_idx];
                    mid_idx += 1;
                    Some((r, old_vals.next().unwrap()))
                } else {
                    None
                };
            } else if old_entry.0.start < is {
                if old_entry.0.end <= ie {
                    let (mut r, val) = cur_old.take().unwrap();
                    r.end = is;
                    push_coalesced(out, r, val);
                    cur_old = if mid_idx < old_len {
                        let r = old_starts[mid_idx]..old_ends[mid_idx];
                        mid_idx += 1;
                        Some((r, old_vals.next().unwrap()))
                    } else {
                        None
                    };
                } else {
                    push_coalesced(out, old_entry.0.start..is, old_entry.1.clone());
                    old_entry.0.start = ie;
                    break;
                }
            } else {
                break;
            }
        }
        if keep(&iv) {
            push_coalesced(out, is..ie, iv);
        }
        while let Some(old_entry) = cur_old.as_mut() {
            if old_entry.0.end <= ie {
                cur_old = if mid_idx < old_len {
                    let r = old_starts[mid_idx]..old_ends[mid_idx];
                    mid_idx += 1;
                    Some((r, old_vals.next().unwrap()))
                } else {
                    None
                };
            } else {
                if old_entry.0.start < ie {
                    old_entry.0.start = ie;
                }
                break;
            }
        }
    }
    if let Some((r, val)) = cur_old {
        push_coalesced(out, r, val);
    }
    while mid_idx < old_len {
        let r = old_starts[mid_idx]..old_ends[mid_idx];
        mid_idx += 1;
        push_coalesced(out, r, old_vals.next().unwrap());
    }
}

pub(super) struct Overlaps<'a, T> {
    starts: &'a [u64],
    ends: &'a [u64],
    values: &'a [T],
    query: Range<u64>,
}

impl<'a, T> Overlaps<'a, T> {
    pub(super) fn empty(query: Range<u64>) -> Self {
        Self {
            starts: &[],
            ends: &[],
            values: &[],
            query,
        }
    }
}

impl<'a, T> Iterator for Overlaps<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (&start, s_rest) = self.starts.split_first()?;
        let (&end, e_rest) = self.ends.split_first()?;
        let (val, v_rest) = self.values.split_first()?;
        self.starts = s_rest;
        self.ends = e_rest;
        self.values = v_rest;
        let part = start.max(self.query.start)..end.min(self.query.end);
        Some((part, val))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.starts.len(), Some(self.starts.len()))
    }
}

impl<T> FusedIterator for Overlaps<'_, T> {}

pub(super) struct RawSlice<'a, T> {
    starts: &'a [u64],
    ends: &'a [u64],
    values: &'a [T],
}

impl<'a, T> RawSlice<'a, T> {
    pub(super) fn empty() -> Self {
        Self {
            starts: &[],
            ends: &[],
            values: &[],
        }
    }
}

impl<'a, T> Iterator for RawSlice<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        let (&start, s_rest) = self.starts.split_first()?;
        let (&end, e_rest) = self.ends.split_first()?;
        let (val, v_rest) = self.values.split_first()?;
        self.starts = s_rest;
        self.ends = e_rest;
        self.values = v_rest;
        Some((start..end, val))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.starts.len(), Some(self.starts.len()))
    }
}

impl<T> FusedIterator for RawSlice<'_, T> {}

pub(super) struct Holes<'a> {
    starts: &'a [u64],
    ends: &'a [u64],
    cursor: u64,
    end: u64,
}

impl Iterator for Holes<'_> {
    type Item = Range<u64>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while let Some((&start, s_rest)) = self.starts.split_first() {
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
        }
        if self.cursor < self.end {
            let hole = self.cursor..self.end;
            self.cursor = self.end;
            return Some(hole);
        }
        None
    }
}

impl FusedIterator for Holes<'_> {}
