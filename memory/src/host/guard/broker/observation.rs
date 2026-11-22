//! Predict bounded CPU observations while retaining each GPU publication proof.
use super::{CpuGuard, PAGE_SIZE, progress::Queue};
use crate::host::guard_linux::Event;
use std::{collections::BTreeMap, io};

const MAX_PAGES: u64 = 64;

#[derive(Default)]
pub(super) struct Observations {
    previous: BTreeMap<u32, (u64, u64)>,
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
        let previous = self.previous.get(&event.tid).copied();
        let sequential = previous.is_some_and(|(last, end)| last < start && start <= end);
        // A retry of the same blocked instruction keeps its original hint.
        let retry = previous.filter(|(last, _)| *last == start);
        let end = if sequential || retry.is_some() {
            let end = limit.min(start.saturating_add(MAX_PAGES * PAGE_SIZE));
            let end = retry.map_or(end, |(_, previous)| end.min(previous));
            queue.unqueued_end(start + PAGE_SIZE, end)?
        } else {
            start + PAGE_SIZE
        };
        if retry.is_none() {
            self.previous.insert(event.tid, (start, end));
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
