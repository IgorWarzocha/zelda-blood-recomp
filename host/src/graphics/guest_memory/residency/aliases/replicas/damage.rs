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
        let writes = &writes[writes.partition_point(|run| run.end <= start)..];
        let writes = &writes[..writes.partition_point(|run| run.start < end)];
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

        // Start from the smaller footprint. A long tiled writer can touch
        // only a few runs of this replica or vice versa.
        let (outer, inner) = if writes.len() <= geometry.len() {
            (writes, geometry)
        } else {
            (geometry, writes)
        };
        let mut clips = outer.iter().flat_map(|span| {
            let start = inner.partition_point(|run| run.end <= span.start);
            inner[start..]
                .iter()
                .take_while(move |run| run.start < span.end)
                .map(move |run| run.start.max(span.start)..run.end.min(span.end))
        });
        let Some(first) = clips.next() else {
            return false;
        };
        if self.is_clean() {
            *self = Self::Partial(Vec::new());
        }
        let Self::Partial(dirty) = self else {
            unreachable!()
        };
        if let Some(second) = clips.next() {
            let mut additions = [first, second].into_iter().chain(clips).peekable();
            if dirty
                .last()
                .is_none_or(|last| last.end <= additions.peek().unwrap().start)
            {
                for range in additions {
                    push(dirty, range);
                }
            } else {
                // Linear union for two interleaved tiled footprints, without
                // moving the tail of the destination once per inserted run.
                let mut old = std::mem::take(dirty).into_iter().peekable();
                while let (Some(a), Some(b)) = (old.peek(), additions.peek()) {
                    let next = if a.start <= b.start {
                        old.next()
                    } else {
                        additions.next()
                    };
                    push(dirty, next.unwrap());
                }
                for range in old.chain(additions) {
                    push(dirty, range);
                }
            }
        } else {
            insert(dirty, first);
        }
        if dirty.as_slice() == geometry {
            *self = Self::Full;
        }
        true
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
