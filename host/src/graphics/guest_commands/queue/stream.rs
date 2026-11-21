//! Admit a sealed prefix at its logical queue position and issue ready work
//! while the caller prepares the suffix. No physical completion is required.
use super::super::{
    list::{Native, Publisher, Realize},
    schedule::{Batch, Gpu},
};
use super::*;
use crate::{
    graphics::{Progress, native_scene},
    map::SharedSpace,
    native_threads::Wake,
};
use std::collections::BTreeSet;

struct Stream<'a> {
    address: u64,
    queue: &'a mut Queue,
    pending: &'a mut BTreeSet<u64>,
    scene: &'a mut Option<native_scene::State>,
    space: SharedSpace,
    progress: Arc<Progress>,
    wake: &'a Wake,
    fragments: usize,
    native_programs: usize,
    issued_programs: usize,
    first_issue_after_programs: Option<usize>,
    complete: bool,
}

impl Publisher for Stream<'_> {
    fn publish(&mut self, owner: &mut Realize<'_>, native: Arc<Native>) -> Result<(), BootFault> {
        Batch::check_new(std::slice::from_ref(&native), owner.resources)?;
        let programs = native.programs.len();
        let batch = Batch::new(vec![native])?;
        self.queue.work.push_back(Work::Batch(batch));
        self.pending.insert(self.address);
        self.fragments += 1;
        self.native_programs += programs;
        let mut gpu = Gpu {
            render: owner.render,
            device: owner.device,
            resources: owner.resources,
            scene: self.scene,
            space: &self.space,
            progress: &self.progress,
            wake: self.wake,
            recording_pool: Some(owner.recording_pool),
            issued_programs: 0,
        };
        let result = gpu.advance(self.queue);
        self.issued_programs += gpu.issued_programs;
        if gpu.issued_programs != 0 && self.first_issue_after_programs.is_none() {
            self.first_issue_after_programs = Some(self.native_programs);
            platform::frame_trace::event(
                "nvn_submit_first_prefix",
                format_args!(
                    "queue={} fragments={} prepared_programs={} issued_programs={}",
                    self.address, self.fragments, self.native_programs, self.issued_programs
                ),
            );
        }
        if matches!(result, Ok(None)) {
            self.pending.remove(&self.address);
        } else {
            // The accepted prefix remains live even if later preparation fails.
            // Its existing worker owns pipeline, event and physical wait progress.
            self.wake.notify();
        }
        result.map(|_| ())
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        platform::frame_trace::event(
            "nvn_submit_stream",
            format_args!(
                "queue={} fragments={} prepared_programs={} issued_programs={} first_issue_after_programs={:?} complete={}",
                self.address,
                self.fragments,
                self.native_programs,
                self.issued_programs,
                self.first_issue_after_programs,
                self.complete
            ),
        );
    }
}

pub(super) fn submit(
    prepared: Prepared,
    guest: &mut GuestDevice,
    address: u64,
) -> Result<(), BootFault> {
    let _realize = platform::frame_trace::Span::begin(
        "nvn_submit_realize",
        format_args!("queue={address} lists={}", prepared.lists.len()),
    );
    let state = &mut guest.commands;
    if state.recording_pool.is_none() {
        let wake = state.wake.clone();
        state.recording_pool =
            Some(nvn::RecordingPool::start(move || wake.notify()).map_err(fault)?);
    }
    let queue = state
        .queues
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN queue", address)))?;
    let modes = queue.device.modes()?;
    let samples = queue.samples.clone();
    let identity = queue.identity;
    let mut bytes = queue.command_bytes;
    for list in &prepared.lists {
        if !queue.device.same_device(&list.device) {
            return Err(fault(
                "submitted NVN command list belongs to another device",
            ));
        }
        bytes = add(bytes, list.command_bytes)?;
    }
    let control_bytes = add(queue.control_bytes, prepared.lists.len() as u64 * 64)?;
    let mut context = queue.context.clone();
    let (space, progress) =
        active::with_rest(|rest| (rest.space.clone(), rest.workers.graphics_progress().clone()));
    let scene_enabled = guest.scene.is_some();
    let mut output = Stream {
        address,
        queue,
        pending: &mut state.pending,
        scene: &mut guest.scene,
        space,
        progress,
        wake: &state.wake,
        fragments: 0,
        native_programs: 0,
        issued_programs: 0,
        first_issue_after_programs: None,
        complete: false,
    };
    let mut owner = Realize {
        queue: identity,
        samples: samples.as_ref(),
        values: &prepared.values,
        device: &mut guest.device,
        resources: &mut guest.resources,
        shaders: &mut guest.shaders,
        render: &mut state.render,
        recording_pool: state.recording_pool.as_ref().unwrap(),
        modes,
        scene_enabled,
    };
    for list in &prepared.lists {
        let (_, outgoing) = list.realize(&context, &mut owner, &mut output)?;
        context = outgoing;
    }
    output.queue.context = context;
    output.queue.command_bytes = bytes;
    output.queue.control_bytes = control_bytes;
    output.complete = true;
    Ok(())
}
