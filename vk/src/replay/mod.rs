//! Asynchronous NVN replay.
//!
//! Each queue keeps its own head. A stopped head is skipped, so another queue
//! can record. Guest tickets receive a physical fence only when their last
//! prefix is recorded. The public fence frontier does not jump a hole.

mod enqueue;
mod finish;
mod item;
mod prefix;
mod ready;
mod run;

pub use enqueue::UNIFORM_BUDGET;
pub use item::{ReplayOp, ReplayPhase, Submission};

use crate::channel::Scheduler;
use crate::completion::Timeline;
use crate::error::Error;
use crate::event::{EventTable, SignalMode};
use crate::image::{DeviceCaps, ImageStore};
use crate::record::Recorder;

use item::{Item, Kind, Queue};

#[derive(Debug)]
pub(crate) struct Replay {
    pub(crate) queues: Vec<Queue>,
    pub(crate) items: Vec<Item>,
    pub(crate) head: Option<usize>,
    pub(crate) tail: Option<usize>,
    pub(crate) fences: Vec<u64>,
    pub(crate) fence_next: u64,
    pub(crate) live: usize,
    pub(crate) stalled: bool,
    pub(crate) uniform_bytes: u64,
    pub(crate) items_queued: u64,
    pub(crate) submits_seen: u64,
    pub(crate) presents_queued: u64,
    pub(crate) presents_done: u64,
    pub(crate) resume_captures: u64,
    pub(crate) releases_done: u64,
    pub(crate) events: EventTable,
}

impl Replay {
    pub(crate) fn new() -> Self {
        Self {
            queues: Vec::new(),
            items: Vec::new(),
            head: None,
            tail: None,
            fences: vec![0],
            fence_next: 0,
            live: 0,
            stalled: false,
            uniform_bytes: 0,
            items_queued: 0,
            submits_seen: 0,
            presents_queued: 0,
            presents_done: 0,
            resume_captures: 0,
            releases_done: 0,
            events: EventTable::new(),
        }
    }

    pub(crate) fn apply_effect(&mut self, effect: &crate::completion::Effect) {
        self.events.apply(effect);
    }

    pub(crate) fn enqueue_submit(&mut self, submission: Submission) -> Result<u64, Error> {
        enqueue::submit(
            self,
            submission.queue,
            &submission.waits,
            submission.handles,
            submission.uniform_bytes,
            submission.has_uniforms,
            submission.capture_epoch,
        )
    }

    pub(crate) fn enqueue_present(&mut self, queue: u64) -> Result<u64, Error> {
        enqueue::present(self, queue)
    }

    pub(crate) fn enqueue_release(&mut self, id: u64) -> Result<(), Error> {
        enqueue::release(self, id)
    }

    pub(crate) fn enqueue_write_back(&mut self, addr: u64) -> Result<(), Error> {
        enqueue::write_back(self, addr)
    }

    pub(crate) fn loose_labels(&self) -> Vec<u64> {
        self.items
            .iter()
            .filter(|item| item.alive && matches!(item.kind, Kind::Release | Kind::WriteBack))
            .map(|item| item.release_id)
            .collect()
    }

    pub(crate) fn signal_cpu(&mut self, event: u64, mode: SignalMode, value: u32) {
        self.events.signal_cpu(event, mode, value);
    }

    pub(crate) fn pump(
        &mut self,
        timeline: &mut Timeline,
        recorder: &mut Recorder,
        channels: &mut Scheduler,
        images: &ImageStore,
        caps: &DeviceCaps,
        gpu: Option<&mut crate::gpu::Session>,
    ) -> Result<u32, Error> {
        run::pump_ready(self, timeline, recorder, channels, images, caps, gpu)
    }
}

impl Replay {
    pub(crate) fn ticket_reached(&self, ticket: u64, done: u64) -> bool {
        ready::ticket_done(self, ticket, done)
    }

    pub(crate) fn frontier(&self, done: u64) -> u64 {
        ready::frontier(self, done)
    }

    pub(crate) fn replayed_submits(&self) -> u64 {
        ready::replayed_submits(self)
    }

    pub(crate) fn contiguous(&self) -> u64 {
        ready::contiguous(self)
    }

    pub(crate) fn phase_of(&self, queue: u64, done: u64, channels: &Scheduler) -> ReplayPhase {
        ready::phase(self, queue, done, channels)
    }

    pub(crate) fn event_value(&self, id: u64) -> u32 {
        self.events.value(id)
    }

    pub(crate) fn physical(&self, ticket: u64) -> Option<u64> {
        let physical = self.fences.get(ticket as usize).copied()?;
        (physical != 0).then_some(physical)
    }
}

impl Default for Replay {
    fn default() -> Self {
        Self::new()
    }
}
