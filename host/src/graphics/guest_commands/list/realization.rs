//! One queue incarnation owns the live operands. Only a runnable action
//! borrows the shared caches; its continuation never carries that loan.
use super::*;
use crate::graphics::native_backend::Preparation;
use std::cell::RefCell;

pub(in crate::graphics) struct Caches {
    pub render: render::Cache,
    pub shaders: guest_shaders::State,
}

pub(in crate::graphics::guest_commands) struct Realization<'a> {
    pub queue: u32,
    pub reservation: usize,
    pub samples: Option<&'a nvn::Samples>,
    pub values: &'a BTreeMap<u64, u64>,
    pub device: &'a mut Preparation,
    pub resources: &'a ReadResources,
    pub caches: &'a RefCell<Caches>,
    pub recording_pool: &'a nvn::RecordingPool,
    pub modes: DeviceModes,
    pub scene_enabled: bool,
}

impl Realization<'_> {
    pub(super) fn wait_reservation(&self) -> Option<usize> {
        super::super::prefix_trace::producer(self.queue).then_some(self.reservation)
    }

    pub(super) fn run<T>(&mut self, run: impl FnOnce(&mut Realize<'_>) -> T) -> T {
        let mut caches = self.caches.borrow_mut();
        let Caches { render, shaders } = &mut *caches;
        run(&mut Realize {
            queue: self.queue,
            samples: self.samples,
            values: self.values,
            device: self.device,
            resources: self.resources,
            shaders,
            render,
            recording_pool: self.recording_pool,
            modes: self.modes,
            scene_enabled: self.scene_enabled,
        })
    }
}
