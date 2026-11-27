//! Predict bounded CPU observations while retaining each GPU publication proof.
use super::{CpuGuard, CpuGuardFault, PAGE_SIZE, progress::Queue};
use crate::host::guard_linux::Event;
use std::{collections::BTreeMap, io};

const STREAM_BYTES: u64 = 8 << 20;

struct Observation {
    start: u64,
    end: u64,
    generation: u64,
    write: bool,
}

#[derive(Default)]
pub(super) struct Observations {
    previous: BTreeMap<u32, Observation>,
    runs: u64,
    pages: u64,
}

impl Observations {
    pub(super) fn select(
        &mut self,
        guard: &CpuGuard,
        queue: &Queue,
        event: &Event,
    ) -> io::Result<(Option<u64>, u64)> {
        let state = guard.state()?;
        let start = event.address;
        let Some((_, limit, generation)) = state.pages.generation_run(start) else {
            return Ok((None, PAGE_SIZE));
        };
        let previous = self
            .previous
            .get(&event.tid)
            .filter(|prior| prior.generation == generation && prior.write == event.write);
        let sequential = previous.is_some_and(|p| p.start < start && start <= p.end);
        // A retry of the same blocked instruction keeps its original hint.
        let retry = previous.filter(|p| p.start == start);
        let window = CpuGuardFault::OBSERVATION_WINDOW_BYTES;
        let end = if sequential || retry.is_some() {
            // A native reader returned at the end of an entire observation
            // window. Let the actual resource owner check whether a single
            // contiguous producer can supply the remainder in one transfer.
            let bytes = if !event.write
                && previous.is_some_and(|p| p.end == start && p.end - p.start >= window)
            {
                STREAM_BYTES
            } else {
                window
            };
            let end = retry.map_or_else(|| start.saturating_add(bytes), |p| p.end);
            let end = limit.min(end);
            queue.unqueued_end(start + PAGE_SIZE, end)?
        } else {
            start + PAGE_SIZE
        };
        if retry.is_none() {
            self.previous.insert(
                event.tid,
                Observation {
                    start,
                    end,
                    generation,
                    write: event.write,
                },
            );
            if end - start > PAGE_SIZE {
                self.runs += 1;
                self.pages += (end - start) / PAGE_SIZE;
                if self.runs.is_power_of_two() {
                    eprintln!(
                        "memory: native GPU fault observation hints runs={} pages={}",
                        self.runs, self.pages
                    );
                }
            }
        }
        Ok((Some(generation), end - start))
    }
}
