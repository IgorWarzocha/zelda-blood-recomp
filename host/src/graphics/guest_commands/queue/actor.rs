//! One preparation worker owns its reusable products for its whole lifetime.
//! The issue owner keeps only the shared demand and recording capabilities.
use super::*;
use crate::graphics::native_backend::{SharedDevice, lock_preparation_device};

pub(in crate::graphics) struct PreparationActor {
    pub(super) caches: admission::Caches,
    pub(super) records: Arc<nvn::RecordingPool>,
    pub(super) native: nvn::Preparation,
    pub(super) scene_enabled: bool,
}

impl PreparationActor {
    pub(in crate::graphics) fn new(owner: &SharedDevice) -> Result<Self, BootFault> {
        let mut guest = lock_preparation_device(owner, "prepare_start")?;
        let native = guest.device.preparation();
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
            caches: admission::Caches { render, shaders },
            records,
            native,
            scene_enabled,
        })
    }
}
