//! Queue continuations borrow the same reusable products for runnable actions.
use super::super::list::Caches;
use super::*;
use crate::graphics::native_backend::{SharedDevice, lock_preparation_device};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};

pub(in crate::graphics) struct PreparationActor {
    pub(in crate::graphics::guest_commands) caches: RefCell<Caches>,
    pub(super) records: Arc<nvn::RecordingPool>,
    pub(super) scene_enabled: bool,
    frozen: Arc<AtomicBool>,
}

impl PreparationActor {
    pub(in crate::graphics) fn new(
        owner: &SharedDevice,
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
}
