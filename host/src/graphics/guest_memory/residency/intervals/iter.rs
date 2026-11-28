//! Zero-allocation iterator adapters and HoleCursor over flat or chunked intervals.
use super::{Intervals, chunked, clip, flat};
use std::ops::{ControlFlow, Range};

pub(super) enum OverlapsIter<'a, T> {
    Empty,
    Flat(flat::Overlaps<'a, T>),
    Chunked(chunked::Overlaps<'a, T>),
}

impl<'a, T> Iterator for OverlapsIter<'a, T> {
    type Item = (Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Empty => None,
            Self::Flat(iter) => iter.next(),
            Self::Chunked(iter) => iter.next(),
        }
    }
}

pub(super) enum HolesIter<'a, T> {
    Flat(flat::Holes<'a, T>),
    Chunked(chunked::Holes<'a, T>),
}

impl<T> Iterator for HolesIter<'_, T> {
    type Item = Range<u64>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat(iter) => iter.next(),
            Self::Chunked(iter) => iter.next(),
        }
    }
}

pub(super) enum RawIter<'a, T> {
    Flat(std::slice::Iter<'a, (Range<u64>, T)>),
    Chunked(chunked::RawOverlaps<'a, T>),
}

impl<'a, T> Iterator for RawIter<'a, T> {
    type Item = (&'a Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat(iter) => iter.next().map(|(r, v)| (r, v)),
            Self::Chunked(iter) => iter.next(),
        }
    }
}

pub(super) enum RangesIter<'a, T> {
    Flat(std::slice::Iter<'a, (Range<u64>, T)>),
    Chunked(chunked::Ranges<'a, T>),
}

impl<'a, T> Iterator for RangesIter<'a, T> {
    type Item = (&'a Range<u64>, &'a T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat(iter) => iter.next().map(|(r, v)| (r, v)),
            Self::Chunked(iter) => iter.next(),
        }
    }
}

pub(super) enum IntoRangesIter<T> {
    Flat(std::vec::IntoIter<(Range<u64>, T)>),
    Chunked(chunked::IntoRanges<T>),
}

impl<T> Iterator for IntoRangesIter<T> {
    type Item = (Range<u64>, T);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Flat(iter) => iter.next(),
            Self::Chunked(iter) => iter.next(),
        }
    }
}

/// One immutable ledger loan. The interval before the remembered covered run
/// is known empty back to the last seek. Sparse queries beyond either end seek
/// directly rather than walking unrelated authority between two input rows.
pub(in crate::graphics::guest_memory) struct HoleCursor<'a, T> {
    pub(super) intervals: &'a Intervals<T>,
    pub(super) gap_start: u64,
    pub(super) covered: Range<u64>,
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
        for (covered, _) in self.intervals.overlaps_raw(at..u64::MAX) {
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

#[allow(dead_code)]
fn _keep_clip_in_scope() -> fn(&Range<u64>, &Range<u64>) -> Option<Range<u64>> {
    clip
}
