//! Currentness of one physical image's original sparse texel footprint.
//! Only bytes with a newly admitted foreign writer need another acquisition.
use std::ops::Range;

pub(super) enum Damage {
    Clean,
    Full,
    Partial(Vec<Range<u64>>),
}

pub(in crate::graphics::guest_memory::residency::aliases) enum Demand<'a> {
    Ready,
    First,
    Full,
    Partial(&'a [Range<u64>]),
}

impl Damage {
    pub(super) fn is_clean(&self) -> bool {
        matches!(self, Self::Clean)
    }

    pub(super) fn demand(&self) -> Demand<'_> {
        match self {
            Self::Clean => Demand::Ready,
            Self::Full => Demand::Full,
            Self::Partial(ranges) => Demand::Partial(ranges),
        }
    }

    /// Both owners supply sorted disjoint physical runs. Keep the intersection,
    /// including partial native words, and union it with earlier damage.
    pub(super) fn mark(&mut self, geometry: &[Range<u64>], writes: &[Range<u64>]) -> bool {
        if matches!(self, Self::Full) || geometry.is_empty() {
            return false;
        }
        let start = geometry[0].start;
        let end = geometry.last().unwrap().end;
        let writes = if writes.is_empty() {
            return false;
        } else if writes[0].end <= start {
            &writes[writes.partition_point(|run| run.end <= start)..]
        } else {
            writes
        };
        let writes = if writes.last().is_some_and(|run| run.start >= end) {
            &writes[..writes.partition_point(|run| run.start < end)]
        } else {
            writes
        };
        if writes.is_empty() {
            return false;
        }
        if matches!(writes, [range] if range.start <= start && range.end >= end)
            || writes == geometry
        {
            *self = Self::Full;
            return true;
        }
        if matches!(self, Self::Partial(old) if old.as_slice() == writes) {
            return false;
        }

        let mut clips = Intersections::new(writes, geometry);
        let Some(first) = clips.next_clip() else {
            return false;
        };
        if self.is_clean() {
            let mut dirty = Vec::with_capacity(writes.len().min(geometry.len()).clamp(4, 512));
            dirty.push(first);
            while let Some(range) = clips.next_clip() {
                push(&mut dirty, range);
            }
            *self = if dirty.as_slice() == geometry {
                Self::Full
            } else {
                Self::Partial(dirty)
            };
            return true;
        }
        let Self::Partial(dirty) = self else {
            unreachable!()
        };
        // Single-pass scan over `clips`: jump straight to `first.start` in `dirty`
        // and only start merging/inserting from the first uncovered clip onward.
        let mut di = if dirty.first().is_some_and(|r| r.end <= first.start) {
            dirty.partition_point(|r| r.end <= first.start)
        } else {
            0
        };
        let mut uncovered = None;
        let mut cur = Some(first);
        while let Some(clip) = cur {
            while di < dirty.len() && dirty[di].end <= clip.start {
                di += 1;
            }
            if di >= dirty.len() || dirty[di].start > clip.start || dirty[di].end < clip.end {
                uncovered = Some(clip);
                break;
            }
            cur = clips.next_clip();
        }
        let Some(first_uncovered) = uncovered else {
            return false;
        };
        if let Some(second) = clips.next_clip() {
            if dirty
                .last()
                .is_none_or(|last| last.end <= first_uncovered.start)
            {
                push(dirty, first_uncovered);
                push(dirty, second);
                while let Some(range) = clips.next_clip() {
                    push(dirty, range);
                }
            } else {
                // Linear union for two interleaved tiled footprints, without
                // moving the tail of the destination once per inserted run.
                let old = std::mem::take(dirty);
                dirty.reserve(old.len() + 2);
                let mut oi = 0usize;
                let mut next_add = Some(first_uncovered);
                let mut pending_second = Some(second);
                while oi < old.len() || next_add.is_some() {
                    let take_old = match (old.get(oi), &next_add) {
                        (Some(a), Some(b)) => a.start <= b.start,
                        (Some(_), None) => true,
                        (None, Some(_)) => false,
                        (None, None) => break,
                    };
                    if take_old {
                        push(dirty, old[oi].clone());
                        oi += 1;
                    } else {
                        push(dirty, next_add.take().unwrap());
                        next_add = pending_second.take().or_else(|| clips.next_clip());
                    }
                }
            }
        } else {
            insert(dirty, first_uncovered);
        }
        if dirty.as_slice() == geometry {
            *self = Self::Full;
        }
        true
    }
}

struct Intersections<'a> {
    outer: &'a [Range<u64>],
    inner: &'a [Range<u64>],
    oi: usize,
    ii: usize,
    gallop: bool,
}

impl<'a> Intersections<'a> {
    #[inline]
    fn new(a: &'a [Range<u64>], b: &'a [Range<u64>]) -> Self {
        let (a, b) = if let (Some(af), Some(al), Some(bf), Some(bl)) =
            (a.first(), a.last(), b.first(), b.last())
        {
            let lo = af.start.max(bf.start);
            let hi = al.end.min(bl.end);
            if lo >= hi {
                (&[][..], &[][..])
            } else {
                let trim = |s: &'a [Range<u64>]| -> &'a [Range<u64>] {
                    let s = if s[0].end <= lo {
                        &s[s.partition_point(|r| r.end <= lo)..]
                    } else {
                        s
                    };
                    if s.last().is_some_and(|r| r.start >= hi) {
                        &s[..s.partition_point(|r| r.start < hi)]
                    } else {
                        s
                    }
                };
                (trim(a), trim(b))
            }
        } else {
            (&[][..], &[][..])
        };
        let (outer, inner) = if a.len() <= b.len() { (a, b) } else { (b, a) };
        let gallop = inner.len() > outer.len().saturating_mul(8);
        Self {
            outer,
            inner,
            oi: 0,
            ii: 0,
            gallop,
        }
    }

    #[inline]
    fn next_clip(&mut self) -> Option<Range<u64>> {
        while self.oi < self.outer.len() && self.ii < self.inner.len() {
            let o = &self.outer[self.oi];
            if self.gallop {
                if self.inner[self.ii].end <= o.start {
                    let rest = &self.inner[self.ii..];
                    let mut step = 1usize;
                    while step < rest.len() && rest[step].end <= o.start {
                        step <<= 1;
                    }
                    let lo = step >> 1;
                    let hi = step.min(rest.len());
                    self.ii += lo + rest[lo..hi].partition_point(|r| r.end <= o.start);
                    if self.ii >= self.inner.len() {
                        return None;
                    }
                }
            } else {
                while self.ii < self.inner.len() && self.inner[self.ii].end <= o.start {
                    self.ii += 1;
                }
                if self.ii >= self.inner.len() {
                    return None;
                }
            }
            let i = &self.inner[self.ii];
            if i.start >= o.end {
                self.oi += 1;
                continue;
            }
            let clip = o.start.max(i.start)..o.end.min(i.end);
            if i.end < o.end {
                self.ii += 1;
            } else if i.end > o.end {
                self.oi += 1;
            } else {
                self.oi += 1;
                self.ii += 1;
            }
            return Some(clip);
        }
        None
    }
}

fn push(ranges: &mut Vec<Range<u64>>, next: Range<u64>) {
    if let Some(last) = ranges.last_mut()
        && next.start <= last.end
    {
        last.end = last.end.max(next.end);
    } else {
        ranges.push(next);
    }
}

fn insert(ranges: &mut Vec<Range<u64>>, mut next: Range<u64>) {
    let start = ranges.partition_point(|run| run.end < next.start);
    let count = ranges[start..].partition_point(|run| run.start <= next.end);
    if count == 0 {
        ranges.insert(start, next);
    } else {
        next.start = next.start.min(ranges[start].start);
        next.end = next.end.max(ranges[start + count - 1].end);
        ranges[start] = next;
        ranges.drain(start + 1..start + count);
    }
}
