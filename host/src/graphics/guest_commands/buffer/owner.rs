//! One mutable recorder per original SDK command-buffer incarnation.
use super::{Buffer, DeviceRef, launch::Kind};
use crate::{fault::BootFault, graphics::fault};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

/// Original registration identity, live until its Finalize transaction revokes it.
pub(in crate::graphics) struct RecorderOwner {
    state: Mutex<Recorder>,
    registered: AtomicBool,
}

impl RecorderOwner {
    pub(super) fn new(device: DeviceRef, sealing: nvn::Sealing) -> Self {
        Self {
            state: Mutex::new(Recorder::new(device, sealing)),
            registered: AtomicBool::new(true),
        }
    }

    pub(in crate::graphics) fn state(&self) -> &Mutex<Recorder> {
        &self.state
    }

    pub(super) fn registered(&self) -> bool {
        self.registered.load(Ordering::Acquire)
    }

    /// Called with this recorder and its original registry both locked.
    pub(super) fn retire(&self) {
        self.registered.store(false, Ordering::Release);
    }
}

pub(crate) struct Recorder {
    pub(super) buffer: Option<Buffer>,
    pub(super) counts: Counts,
}

impl Recorder {
    pub(super) fn new(device: DeviceRef, sealing: nvn::Sealing) -> Self {
        Self {
            buffer: Some(Buffer::new(device, sealing)),
            counts: Counts::default(),
        }
    }

    pub(super) fn buffer(&mut self, address: u64) -> Result<&mut Buffer, BootFault> {
        self.buffer
            .as_mut()
            .ok_or_else(|| fault(("retired NVN command buffer", address)))
    }

    pub(in crate::graphics) fn note_local(&mut self, waited: bool, selected: bool) {
        self.counts.local_calls = self.counts.local_calls.saturating_add(1);
        self.counts.local_waits = self.counts.local_waits.saturating_add(u64::from(waited));
        self.counts.note_selection(selected);
    }

    pub(in crate::graphics) fn note_native(&mut self, waited: bool, selected: bool) {
        self.counts.native_calls += 1;
        self.counts.native_waits += u64::from(waited);
        self.counts.note_selection(selected);
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Counts {
    local_calls: u64,
    local_waits: u64,
    native_calls: u64,
    native_waits: u64,
    selection_hits: u64,
    selection_misses: u64,
    clear_launches: u64,
    dispatch_launches: u64,
    draw_launches: u64,
}

impl Counts {
    pub(super) fn note_launch(&mut self, kind: Kind) {
        let completed = match kind {
            Kind::Clear => &mut self.clear_launches,
            Kind::Dispatch => &mut self.dispatch_launches,
            Kind::Draw => &mut self.draw_launches,
        };
        *completed = completed.saturating_add(1);
    }

    fn note_selection(&mut self, hit: bool) {
        self.selection_hits = self.selection_hits.saturating_add(u64::from(hit));
        self.selection_misses = self.selection_misses.saturating_add(u64::from(!hit));
    }

    pub(in crate::graphics::guest_commands) fn include(&mut self, other: Self) {
        self.local_calls += other.local_calls;
        self.local_waits += other.local_waits;
        self.native_calls += other.native_calls;
        self.native_waits += other.native_waits;
        self.selection_hits += other.selection_hits;
        self.selection_misses += other.selection_misses;
        self.clear_launches += other.clear_launches;
        self.dispatch_launches += other.dispatch_launches;
        self.draw_launches += other.draw_launches;
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "local_calls={} local_waits={} native_buffer_calls={} native_buffer_waits={} selection_hits={} selection_misses={} clear_launches={} dispatch_launches={} draw_launches={}",
            self.local_calls,
            self.local_waits,
            self.native_calls,
            self.native_waits,
            self.selection_hits,
            self.selection_misses,
            self.clear_launches,
            self.dispatch_launches,
            self.draw_launches,
        )
    }
}
