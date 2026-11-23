//! Queue continuations borrow the same reusable products for runnable actions.
use super::super::list::Caches;
use super::*;
use crate::graphics::native_backend::{SharedDevice, lock_preparation_device};
use std::cell::RefCell;

pub(in crate::graphics) struct PreparationActor {
    pub(super) caches: RefCell<Caches>,
    pub(super) records: Arc<nvn::RecordingPool>,
    pub(super) scene_enabled: bool,
}

impl PreparationActor {
    pub(in crate::graphics) fn new(owner: &SharedDevice) -> Result<Self, BootFault> {
        let mut guest = lock_preparation_device(owner, "prepare_start")?;
        let scene_enabled = guest.scene.is_some();
        let state = &mut guest.commands;
        if state.recording_pool.is_none() {
            let wake = state.wake.clone();
            state.recording_pool = Some(Arc::new(
                nvn::RecordingPool::start(move || wake.notify()).map_err(fault)?,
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
        })
    }

    pub(in crate::graphics) fn begin(&self) -> Result<(), BootFault> {
        self.caches.borrow_mut().shaders.begin_preparation()
    }

    pub(in crate::graphics) fn end(&self) {
        self.caches.borrow_mut().shaders.end_preparation();
    }
}
