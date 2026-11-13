//! Private VkBuffer hazards retain byte precision across queue submissions.
use super::{Access, Barrier, State};
use ash::vk;
use std::collections::BTreeMap;

const MAX_RANGES: usize = 4096;

#[derive(Clone, Copy)]
struct Span {
    end: u64,
    state: State,
}

#[derive(Default)]
pub(super) struct Buffer {
    ranges: BTreeMap<u64, Span>,
}

impl Buffer {
    pub(super) fn record(&mut self, accesses: &mut [Access], barrier: &mut Barrier) {
        accesses.sort_unstable_by_key(|access| access.range);
        let mut count = 0;
        for index in 0..accesses.len() {
            let access = accesses[index];
            if access.range.0 == access.range.1 {
                continue;
            }
            if count != 0 && accesses[count - 1].range == access.range {
                accesses[count - 1].stage |= access.stage;
                accesses[count - 1].write |= access.write;
            } else {
                accesses[count] = access;
                count += 1;
            }
        }
        let accesses = &accesses[..count];
        if accesses.windows(2).all(|a| a[0].range.1 <= a[1].range.0) {
            for access in accesses {
                self.record_span(access.range, access.stage, access.write, barrier);
            }
        } else {
            // Canonicalise the whole command first. Updating the ledger for
            // each binding would invent hazards between aliases in that command.
            self.record_overlapping(accesses, barrier);
        }
        self.compact();
    }

    fn record_overlapping(&mut self, accesses: &[Access], barrier: &mut Barrier) {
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
        for (position, stage, write, begin) in events {
            if position > at && stages != 0 {
                self.record_span(
                    (at, position),
                    vk::PipelineStageFlags2::from_raw(stages),
                    writers != 0,
                    barrier,
                );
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
    }

    fn record_span(
        &mut self,
        (start, end): (u64, u64),
        stage: vk::PipelineStageFlags2,
        write: bool,
        barrier: &mut Barrier,
    ) {
        if self.ranges.is_empty() {
            self.insert_fresh(start, end, stage, write);
            return;
        }
        if self.ranges.len() == 1 {
            let mut entry = self.ranges.first_entry().unwrap();
            if *entry.key() == start && entry.get().end == end {
                barrier.include(entry.get_mut().state.record(stage, write));
                return;
            }
        }
        self.split(start);
        self.split(end);
        let covered: Vec<_> = self
            .ranges
            .range(start..end)
            .map(|(&start, &span)| (start, span))
            .collect();
        let mut cursor = start;
        for (at, mut span) in covered {
            if cursor < at {
                self.insert_fresh(cursor, at, stage, write);
            }
            barrier.include(span.state.record(stage, write));
            cursor = span.end;
            self.ranges.insert(at, span);
        }
        if cursor < end {
            self.insert_fresh(cursor, end, stage, write);
        }
        self.coalesce(start, end);
    }

    fn insert_fresh(&mut self, start: u64, end: u64, stage: vk::PipelineStageFlags2, write: bool) {
        let mut state = State::default();
        state.record(stage, write);
        self.ranges.insert(start, Span { end, state });
    }

    fn split(&mut self, at: u64) {
        let Some((&start, &span)) = self.ranges.range(..at).next_back() else {
            return;
        };
        if span.end > at {
            self.ranges.get_mut(&start).unwrap().end = at;
            self.ranges.insert(at, span);
        }
    }

    fn coalesce(&mut self, start: u64, end: u64) {
        let first = self
            .ranges
            .range(..start)
            .next_back()
            .map_or(start, |(&at, _)| at);
        let keys: Vec<_> = self.ranges.range(first..=end).map(|(&at, _)| at).collect();
        let Some(&first) = keys.first() else { return };
        let mut previous = first;
        for at in keys.into_iter().skip(1) {
            let left = self.ranges[&previous];
            let right = self.ranges[&at];
            if left.end == at && left.state == right.state {
                self.ranges.get_mut(&previous).unwrap().end = right.end;
                self.ranges.remove(&at);
            } else {
                previous = at;
            }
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
            let mut old = std::mem::take(&mut self.ranges).into_iter();
            while let Some((start, mut left)) = old.next() {
                if let Some((_, right)) = old.next() {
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
                self.ranges.insert(start, left);
            }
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
