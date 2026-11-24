//! Admit sequential native access in bounded runs without bypassing GPU owners.
use super::{CpuGuard, PAGE_SIZE, State, progress::Queue};
use crate::host::guard_linux::{self, Event};
use std::{collections::BTreeMap, io};

const STREAM_PAGES: u64 = 64;

#[derive(Default)]
pub(super) struct Streams {
    next: BTreeMap<u32, u64>,
    read_ahead: u64,
}

impl Streams {
    pub(super) fn finish(
        &mut self,
        guard: &CpuGuard,
        state: &mut State,
        queue: &Queue,
        event: &Event,
    ) -> io::Result<()> {
        let synchronous = state.sync.contains(event.address);
        if event.write_protect || (event.write && synchronous) {
            self.next.remove(&event.tid);
            return guard.finish_event(state, event);
        }
        // Keep independent streams when native guest threads interleave faults.
        // Prediction only chooses how far to check; it never grants permission.
        let sequential = self.next.get(&event.tid) == Some(&event.address);
        let extent = if sequential {
            run(guard, state, queue, event)?
        } else {
            None
        };
        if let Some(extent) = extent {
            self.read_ahead += extent / PAGE_SIZE - 1;
        } else {
            guard.finish_event(state, event)?;
        }
        self.next
            .insert(event.tid, event.address + extent.unwrap_or(PAGE_SIZE));
        Ok(())
    }

    pub(super) fn report(&self) {
        if self.read_ahead != 0 {
            eprintln!(
                "memory: native minor access streams extra_protected_pages={}",
                self.read_ahead
            );
        }
    }
}

fn run(
    guard: &CpuGuard,
    state: &mut State,
    queue: &Queue,
    event: &Event,
) -> io::Result<Option<u64>> {
    let start = event.address;
    let Some(view) = state
        .views
        .iter()
        .find(|v| v.start <= start && start < v.end)
    else {
        return Ok(None);
    };
    let limit = start.saturating_add(STREAM_PAGES * PAGE_SIZE).min(view.end);
    let (_, end, synchronous) = state
        .sync
        .spans(start, limit)
        .next()
        .expect("registered native stream has a nonempty span");
    // A neighbouring GPU guard or queued fault keeps its own publication and
    // event order. No unrelated page is admitted by widening this CPU access.
    let end = state
        .pages
        .intersections(start, end)
        .next()
        .map_or(end, |(lo, _)| lo);
    let end = queue.unqueued_end(start, end)?;
    if end <= start + PAGE_SIZE {
        return Ok(None);
    }
    guard_linux::resume_run(guard.fd(synchronous), start, end - start).map(Some)
}
