//! Queue continuations borrow the same reusable products for runnable actions.
use super::super::list::Caches;
use super::*;
use crate::graphics::native_backend::{SharedDevice, lock_preparation_device};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

// The Forest event producer is already first in each realization sweep.
// The opt-in experiment makes a new admission visible *inside* older polls.
pub(in crate::graphics) const PREFERRED_QUEUE: u32 = 1;

pub(in crate::graphics) struct PreparationActor {
    pub(in crate::graphics::guest_commands) caches: RefCell<Caches>,
    pub(super) records: Arc<nvn::RecordingPool>,
    pub(super) scene_enabled: bool,
    priority_arrival: Option<Arc<AtomicU64>>,
    seen_arrival: Cell<u64>,
    frozen: Arc<AtomicBool>,
}

impl PreparationActor {
    pub(in crate::graphics) fn new(
        owner: &SharedDevice,
        priority_arrival: Option<Arc<AtomicU64>>,
        frozen: Arc<AtomicBool>,
    ) -> Result<Self, BootFault> {
        let mut guest = lock_preparation_device(owner, "prepare_start")?;
        let scene_enabled = guest.scene.is_some();
        let preparation = guest.device.preparation();
        let state = &mut guest.commands;
        if state.recording_pool.is_none() {
            let wake = state.wake.clone();
            state.recording_pool = Some(Arc::new(
                nvn::RecordingPool::start(&preparation, move || wake.notify()).map_err(fault)?,
            ));
        }
        let records = state.recording_pool.as_ref().unwrap().clone();
        state.render_demand = state.render.demand();
        let render = std::mem::take(&mut state.render);
        let shaders = guest.shaders.take_preparation();
        Ok(Self {
            caches: RefCell::new(Caches { render, shaders }),
            records,
            scene_enabled,
            priority_arrival,
            seen_arrival: Cell::new(0),
            frozen,
        })
    }

    pub(in crate::graphics) fn frozen(&self) -> bool {
        self.frozen.load(Ordering::Acquire)
    }

    /// Nonjoining close after native issue retires. Original owner drops join
    /// entered jobs after suspended continuations release their receipts.
    pub(in crate::graphics) fn cancel(&self) {
        let mut caches = self.caches.borrow_mut();
        caches.shaders.cancel_compilation();
        caches.render.cancel_preparation();
    }

    pub(in crate::graphics) fn observe_arrivals(&self) {
        if let Some(arrival) = &self.priority_arrival {
            self.seen_arrival.set(arrival.load(Ordering::Acquire));
        }
    }

    pub(in crate::graphics) fn has_arrival(&self) -> bool {
        self.priority_arrival
            .as_ref()
            .is_some_and(|arrival| arrival.load(Ordering::Acquire) != self.seen_arrival.get())
    }

    pub(in crate::graphics) fn preempt(&self, queue: u32) -> bool {
        self.frozen() || (queue != PREFERRED_QUEUE && self.has_arrival())
    }
}
