//! Private VkBuffer hazards retain byte precision across queue submissions.
use super::{Access, State, barriers::BufferBarriers};
use ash::vk;
mod batch;

const MAX_RANGES: usize = 4096;

#[derive(Clone, Copy)]
pub(super) struct Span {
    start: u64,
    end: u64,
    state: State,
}

#[derive(Default)]
pub(super) enum Buffer {
    #[default]
    Empty,
    Single(Span),
    Multiple(Ranges),
}

pub(super) struct Ranges {
    // Bounded, ordered and disjoint. Contiguous storage avoids tree-node
    // allocation and repeated root walks for every dependency boundary.
    ranges: Vec<Span>,
}

impl Buffer {
    pub(super) fn writers(&self, start: u64, end: u64) -> vk::PipelineStageFlags2 {
        match self {
            Self::Empty => vk::PipelineStageFlags2::NONE,
            Self::Single(span) if span.start < end && start < span.end => span.state.writer,
            Self::Single(_) => vk::PipelineStageFlags2::NONE,
            Self::Multiple(ranges) => {
                let first = ranges.ranges.partition_point(|span| span.end <= start);
                ranges.ranges[first..]
                    .iter()
                    .take_while(|span| span.start < end)
                    .fold(vk::PipelineStageFlags2::NONE, |stages, span| {
                        stages | span.state.writer
                    })
            }
        }
    }

    pub(super) fn record(
        &mut self,
        accesses: &mut [Access],
        barriers: &mut BufferBarriers<'_>,
        replacement: &mut Vec<Span>,
    ) {
        // Dependencies::record already orders each resource group by range.
        let mut count = 0;
        for index in 0..accesses.len() {
            let access = accesses[index];
            if access.range.0 == access.range.1 {
                continue;
            }
            if count != 0 {
                let previous = &mut accesses[count - 1];
                if previous.range == access.range {
                    previous.stage |= access.stage;
                    previous.write |= access.write;
                    continue;
                }
                // Contiguous pieces with the same stages/permissions are one
                // span, even when the copy or binding declarations are split.
                if previous.range.1 >= access.range.0
                    && previous.stage == access.stage
                    && previous.write == access.write
                {
                    previous.range.1 = previous.range.1.max(access.range.1);
                    continue;
                }
            }
            accesses[count] = access;
            count += 1;
        }
        let accesses = &accesses[..count];
        match accesses {
            [] => return,
            [access] => {
                let (start, end) = access.range;
                match self {
                    Self::Empty => {
                        let mut state = State::default();
                        state.record(access.stage, access.write);
                        *self = Self::Single(Span { start, end, state });
                        return;
                    }
                    Self::Single(span) if span.start == start && span.end == end => {
                        barriers.push(start, end, span.state.record(access.stage, access.write));
                        return;
                    }
                    Self::Single(span)
                        if !access.write
                            && span.start <= start
                            && end <= span.end
                            && span.state.read_covered(access.stage) =>
                    {
                        return;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        let ranges = match self {
            Self::Multiple(ranges) => ranges,
            single => {
                let initial = match single {
                    Self::Single(span) => vec![*span],
                    _ => Vec::new(),
                };
                *single = Self::Multiple(Ranges { ranges: initial });
                let Self::Multiple(ranges) = single else {
                    unreachable!()
                };
                ranges
            }
        };
        if accesses.windows(2).all(|a| a[0].range.1 <= a[1].range.0) {
            ranges.record_disjoint(accesses, barriers, replacement);
        } else {
            // Canonicalise the whole command first. Updating the ledger for
            // each binding would invent hazards between aliases in that command.
            ranges.record_overlapping(accesses, barriers, replacement);
        }
        ranges.compact();
    }
}

impl Ranges {
    fn record_overlapping(
        &mut self,
        accesses: &[Access],
        barriers: &mut BufferBarriers<'_>,
        replacement: &mut Vec<Span>,
    ) {
        let mut events = Vec::with_capacity(accesses.len() * 2);
        for access in accesses {
            events.push((access.range.0, access.stage, access.write, true));
            events.push((access.range.1, access.stage, access.write, false));
        }
        events.sort_unstable_by_key(|event| event.0);
        let mut counts = [0usize; 64];
        let mut stages = 0u64;
        let mut writers = 0usize;
        let mut at = events[0].0;
        let mut disjoint: Vec<Access> = Vec::new();
        for (position, stage, write, begin) in events {
            if position > at && stages != 0 {
                let access = Access {
                    resource: accesses[0].resource,
                    range: (at, position),
                    stage: vk::PipelineStageFlags2::from_raw(stages),
                    write: writers != 0,
                };
                if let Some(previous) = disjoint.last_mut().filter(|previous| {
                    previous.range.1 == at
                        && previous.stage == access.stage
                        && previous.write == access.write
                }) {
                    previous.range.1 = position;
                } else {
                    disjoint.push(access);
                }
            }
            let mut bits = stage.as_raw();
            while bits != 0 {
                let index = bits.trailing_zeros() as usize;
                let bit = 1u64 << index;
                bits &= !bit;
                if begin {
                    counts[index] += 1;
                    stages |= bit;
                } else {
                    counts[index] -= 1;
                    if counts[index] == 0 {
                        stages &= !bit;
                    }
                }
            }
            if write {
                if begin {
                    writers += 1;
                } else {
                    writers -= 1;
                }
            }
            at = position;
        }
        self.record_disjoint(&disjoint, barriers, replacement);
    }

    fn record_span(
        &mut self,
        (start, end): (u64, u64),
        stage: vk::PipelineStageFlags2,
        write: bool,
        barriers: &mut BufferBarriers<'_>,
    ) {
        if self.ranges.is_empty() {
            self.insert_fresh(start, end, stage, write);
            return;
        }
        if self.ranges.len() == 1 {
            let span = &mut self.ranges[0];
            if span.start == start && span.end == end {
                barriers.push(start, end, span.state.record(stage, write));
                return;
            }
        }
        if write {
            self.record_write(start, end, stage, barriers);
            return;
        }
        if self.read_covered(start, end, stage) {
            return;
        }
        let mut index = self.split(start);
        self.split(end);
        let mut cursor = start;
        while cursor < end {
            let next = self
                .ranges
                .get(index)
                .map_or(end, |span| span.start.min(end));
            if cursor < next {
                let mut state = State::default();
                state.record(stage, write);
                self.ranges.insert(
                    index,
                    Span {
                        start: cursor,
                        end: next,
                        state,
                    },
                );
                cursor = next;
            } else {
                let span = &mut self.ranges[index];
                barriers.push(span.start, span.end, span.state.record(stage, write));
                cursor = span.end;
            }
            index += 1;
        }
        self.coalesce(start, end);
    }

    fn record_write(
        &mut self,
        start: u64,
        end: u64,
        stage: vk::PipelineStageFlags2,
        barriers: &mut BufferBarriers<'_>,
    ) {
        let first = self.ranges.partition_point(|span| span.end <= start);
        let last = self.ranges.partition_point(|span| span.start < end);
        // A write replaces every overlapping state with the same new writer.
        // Fold all prior readers/writers before replacing geometry once; no
        // boundary split, gap insertion or transient history is needed.
        for span in &self.ranges[first..last] {
            let mut previous = span.state;
            barriers.push(
                start.max(span.start),
                end.min(span.end),
                previous.record(stage, true),
            );
        }
        let mut state = State::default();
        state.record(stage, true);
        let written = Span { start, end, state };
        let mut replacement = [written; 3];
        let mut count = 0;
        if first < last && self.ranges[first].start < start {
            replacement[count] = Span {
                end: start,
                ..self.ranges[first]
            };
            count += 1;
        }
        replacement[count] = written;
        count += 1;
        if first < last && self.ranges[last - 1].end > end {
            replacement[count] = Span {
                start: end,
                ..self.ranges[last - 1]
            };
            count += 1;
        }
        self.ranges
            .splice(first..last, replacement.into_iter().take(count));
        self.coalesce(start, end);
    }

    fn read_covered(&self, start: u64, end: u64, stage: vk::PipelineStageFlags2) -> bool {
        let first = self.ranges.partition_point(|span| span.end <= start);
        let mut cursor = start;
        for span in &self.ranges[first..] {
            // A hit may cross several states, but never a byte gap or an
            // unseen reader stage. No ledger mutation or new barrier remains.
            if span.start > cursor || !span.state.read_covered(stage) {
                return false;
            }
            cursor = cursor.max(span.end);
            if cursor >= end {
                return true;
            }
        }
        false
    }

    fn insert_fresh(&mut self, start: u64, end: u64, stage: vk::PipelineStageFlags2, write: bool) {
        let mut state = State::default();
        state.record(stage, write);
        self.ranges.push(Span { start, end, state });
    }

    fn split(&mut self, at: u64) -> usize {
        let index = self.ranges.partition_point(|span| span.start < at);
        if index != 0 && self.ranges[index - 1].end > at {
            let mut right = self.ranges[index - 1];
            self.ranges[index - 1].end = at;
            right.start = at;
            self.ranges.insert(index, right);
        }
        index
    }

    fn coalesce(&mut self, start: u64, end: u64) {
        let first = self
            .ranges
            .partition_point(|span| span.start < start)
            .saturating_sub(1);
        let mut read = first + 1;
        let mut write = read;
        while read < self.ranges.len() && self.ranges[read].start <= end {
            let right = self.ranges[read];
            let left = &mut self.ranges[write - 1];
            if left.end == right.start && left.state == right.state {
                left.end = right.end;
            } else {
                self.ranges[write] = right;
                write += 1;
            }
            read += 1;
        }
        if write != read {
            self.ranges.copy_within(read.., write);
            self.ranges.truncate(self.ranges.len() - (read - write));
        }
    }

    fn compact(&mut self) {
        if self.ranges.len() <= MAX_RANGES {
            return;
        }
        let before = self.ranges.len();
        // Bound long-lived pool fragmentation by conservatively joining pairs.
        // Retain every writer/reader. Only visibility shared by all writers
        // survives, so compaction can add dependencies but never remove one.
        while self.ranges.len() > MAX_RANGES {
            let mut read = 0;
            let mut write = 0;
            while read < self.ranges.len() {
                let mut left = self.ranges[read];
                read += 1;
                if let Some(right) = self.ranges.get(read).copied() {
                    read += 1;
                    left.end = right.end;
                    left.state.visible = if left.state.writer.is_empty() {
                        right.state.visible
                    } else if right.state.writer.is_empty() {
                        left.state.visible
                    } else {
                        left.state.visible & right.state.visible
                    };
                    left.state.writer |= right.state.writer;
                    left.state.readers |= right.state.readers;
                }
                self.ranges[write] = left;
                write += 1;
            }
            self.ranges.truncate(write);
        }
        static COMPACTIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = COMPACTIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "vk.dependencies range_compactions={count} ranges_before={before} ranges_after={} limit={MAX_RANGES}",
                self.ranges.len()
            );
        }
    }
}
