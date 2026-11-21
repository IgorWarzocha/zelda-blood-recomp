//! Publish retained native prefixes through the queue reservation while their
//! suffix is prepared without the shared GuestDevice owner or a virtual core.
use super::super::{
    list::{Native, Publisher, Realize},
    schedule::{Batch, Gpu},
    sync::SyncPlan,
};
use super::*;
use crate::{
    graphics::{
        Progress,
        guest_memory::{BufferDirectory, ReadOwners, ReadResources},
        native_backend::{Preparation, SharedDevice, lock_device},
    },
    map::SharedSpace,
};

struct Stream {
    owner: SharedDevice,
    address: u64,
    reservation: Arc<Reservation>,
    syncs: SyncPlan,
    space: SharedSpace,
    progress: Arc<Progress>,
    fragments: usize,
    native_programs: usize,
    issued_programs: usize,
    first_issue_after_programs: Option<usize>,
    complete: bool,
}

impl Publisher for Stream {
    fn publish(&mut self, _: &mut Realize<'_>, native: Arc<Native>) -> Result<(), BootFault> {
        let mut guest = super::admission::lock_preparation_device(&self.owner, "prepare_publish")?;
        Batch::check_new(std::slice::from_ref(&native), &guest.resources)?;
        let at = guest
            .commands
            .queues
            .get(&self.address)
            .ok_or_else(|| fault("NVN preparation lost its queue"))?
            .work
            .iter()
            .rposition(|work| {
                matches!(work, Work::Preparing(reserved) if Arc::ptr_eq(reserved, &self.reservation))
            })
            .ok_or_else(|| fault("NVN preparation lost its reserved logical end"))?;
        // Establish the insertion point before accepting any sync publication.
        // Device ownership keeps this queue and marker fixed through insertion.
        let programs = native.programs.len();
        let points = native.points.len();
        let batch = Batch::new(vec![native], &mut self.syncs)?;
        let fragment = batch.end.trace_key();
        let GuestDevice {
            commands: state,
            device,
            resources,
            scene,
            ..
        } = &mut *guest;
        let queue = state
            .queues
            .get_mut(&self.address)
            .expect("validated preparation queue");
        queue.work.insert(at, Work::Batch(batch));
        state.pending.insert(self.address);
        self.fragments += 1;
        self.native_programs += programs;
        let reservation = self.reservation.end.trace_key();
        let word_wait = queue.waiting_word;
        let head = queue
            .work
            .front()
            .expect("accepted NVN fragment")
            .end()
            .trace_key();
        platform::frame_trace::event(
            "nvn_prefix_accepted",
            format_args!(
                "queue={} reservation={reservation} fragment={fragment} ordinal={} head={head} programs={programs} points={points} worker_wait={word_wait} after_reservation={}",
                self.address,
                self.fragments,
                queue.work.len() - at - 2
            ),
        );
        // A suffix cannot satisfy the guest word at the head. The queue
        // worker already owns the signal wake and bounded native-store recheck.
        // The first blocked observation and reservation close still wake it.
        if word_wait {
            return Ok(());
        }
        let mut gpu = Gpu {
            demand: &state.render_demand,
            device,
            resources,
            scene,
            space: &self.space,
            progress: &self.progress,
            wake: &state.wake,
            recording_pool: state.recording_pool.as_deref(),
            issued_programs: 0,
        };
        let result = gpu.advance(queue);
        if let Ok(Some(block)) = &result {
            use super::super::schedule::Block;
            let (kind, dependency) = match block {
                Block::Issue(kind, dependency) => (*kind, *dependency),
                Block::GuestWord(word) => ("guest-word", *word),
                Block::Physical(receipt) => ("physical", receipt.value()),
                Block::Publish(word) => ("cpu-publication", *word),
            };
            let head = queue
                .work
                .front()
                .expect("blocked NVN queue")
                .end()
                .trace_key();
            platform::frame_trace::event(
                "nvn_prefix_block",
                format_args!(
                    "queue={} reservation={reservation} fragment={fragment} ordinal={} head={head} kind={kind} dependency={dependency} issued_programs={}",
                    self.address, self.fragments, gpu.issued_programs
                ),
            );
        }
        self.issued_programs += gpu.issued_programs;
        if gpu.issued_programs != 0 && self.first_issue_after_programs.is_none() {
            self.first_issue_after_programs = Some(self.native_programs);
            platform::frame_trace::event(
                "nvn_submit_first_prefix",
                format_args!(
                    "queue={} fragments={} prepared_programs={} issued_programs={}",
                    self.address, self.fragments, self.native_programs, self.issued_programs,
                ),
            );
        }
        // The reservation remains pending even when the ready prefix drained.
        // Both the next publication and final close notify the existing worker.
        state.wake.notify();
        result.map(|_| ())
    }
}

impl Drop for Stream {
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
                self.complete,
            ),
        );
    }
}

pub(in crate::graphics) struct Accepted {
    prepared: Prepared,
    buffers: Arc<BufferDirectory>,
    resources: ReadOwners,
    address: u64,
    reservation: Arc<Reservation>,
    syncs: SyncPlan,
    modes: crate::graphics::native_backend::DeviceModes,
}

pub(super) fn admit(
    prepared: Prepared,
    shared: &SharedDevice,
    address: u64,
) -> Result<Accepted, BootFault> {
    let _admit =
        platform::frame_trace::Span::begin("nvn_submit_owner", format_args!("queue={address}"));
    let mut guest = lock_device(shared)?;
    let buffers = guest.resources.buffer_snapshot()?;
    let resources = guest.resources.read_owners()?;
    let queue = guest
        .commands
        .queues
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN queue", address)))?;
    let modes = queue.device.modes()?;
    let mut bytes = queue.command_bytes;
    for list in &prepared.lists {
        if !queue.device.same_device(&list.device) {
            return Err(fault(
                "submitted NVN command list belongs to another device",
            ));
        }
        bytes = add(bytes, list.command_bytes)?;
    }
    let control = add(queue.control_bytes, prepared.lists.len() as u64 * 64)?;
    let syncs = SyncPlan::capture(&prepared.lists)?;
    let reservation = Reservation::new();
    queue.command_bytes = bytes;
    queue.control_bytes = control;
    queue.work.push_back(Work::Preparing(reservation.clone()));
    guest.commands.pending.insert(address);
    guest.commands.wake.notify();
    platform::frame_trace::event(
        "nvn_submit_admitted",
        format_args!(
            "queue={address} lists={} buffer_directory={} buffer_wrappers={}",
            prepared.lists.len(),
            buffers.generation(),
            buffers.len(),
        ),
    );
    Ok(Accepted {
        prepared,
        buffers,
        resources,
        address,
        reservation,
        syncs,
        modes,
    })
}

impl Accepted {
    pub(in crate::graphics) fn issue(self, shared: SharedDevice) -> Result<(), BootFault> {
        submit(self, shared)
    }
}

fn submit(accepted: Accepted, shared: SharedDevice) -> Result<(), BootFault> {
    let Accepted {
        prepared,
        buffers,
        resources,
        address,
        reservation,
        syncs,
        modes,
    } = accepted;
    let _realize = platform::frame_trace::Span::begin(
        "nvn_submit_realize",
        format_args!("queue={address} lists={}", prepared.lists.len()),
    );
    let (space, progress) =
        active::with_rest(|rest| (rest.space.clone(), rest.workers.graphics_progress().clone()));
    let (mut loan, mut context, samples, identity, scene_enabled, records, native) = {
        let mut guest = super::admission::lock_preparation_device(&shared, "prepare_open")?;
        let scene_enabled = guest.scene.is_some();
        let native = guest.device.preparation();
        let state = &mut guest.commands;
        if state.recording_pool.is_none() {
            let wake = state.wake.clone();
            state.recording_pool = Some(Arc::new(
                nvn::RecordingPool::start(move || wake.notify()).map_err(fault)?,
            ));
        }
        let records = state.recording_pool.as_ref().unwrap().clone();
        let queue = state
            .queues
            .get(&address)
            .ok_or_else(|| fault("accepted NVN queue retired before preparation"))?;
        // The worker processes accepted submissions in admission order. The
        // incoming context is the previous submission's completed context,
        // never a stale snapshot taken while that predecessor was preparing.
        let (context, samples, identity) =
            (queue.context.clone(), queue.samples.clone(), queue.identity);
        let loan = admission::Loan::new(shared.clone(), &mut guest, reservation.clone())?;
        (
            loan,
            context,
            samples,
            identity,
            scene_enabled,
            records,
            native,
        )
    };
    let mut device = Preparation::new(shared.clone(), native);
    let resources = ReadResources::new(resources, buffers);
    let mut output = Stream {
        owner: shared.clone(),
        address,
        reservation,
        syncs,
        space,
        progress,
        fragments: 0,
        native_programs: 0,
        issued_programs: 0,
        first_issue_after_programs: None,
        complete: false,
    };
    let result = {
        let _detached = platform::frame_trace::Span::begin(
            "nvn_submit_detached",
            format_args!("queue={address}"),
        );
        let caches = loan.caches();
        let mut owner = Realize {
            queue: identity,
            samples: samples.as_ref(),
            values: &prepared.values,
            device: &mut device,
            resources: &resources,
            shaders: &mut caches.shaders,
            render: &mut caches.render,
            recording_pool: &records,
            modes,
            scene_enabled,
        };
        (|| {
            for list in &prepared.lists {
                let (_, outgoing) = list.realize(&context, &mut owner, &mut output)?;
                context = outgoing;
            }
            if !output.syncs.is_empty() {
                return Err(fault("NVN preparation omitted reserved sync actions"));
            }
            let mut guest = super::admission::lock_preparation_device(&shared, "prepare_context")?;
            let queue = guest
                .commands
                .queues
                .get_mut(&address)
                .ok_or_else(|| fault("NVN preparation queue retired before completion"))?;
            queue.context = context;
            output.complete = true;
            Ok(())
        })()
    };
    let (mappings, cold_images) = device.counters();
    platform::frame_trace::event(
        "nvn_submit_detached_summary",
        format_args!(
            "queue={address} fragments={} prepared_programs={} caller_issued_programs={} resource_captures={} mapping_admissions={mappings} cold_images={cold_images} complete={}",
            output.fragments,
            output.native_programs,
            output.issued_programs,
            resources.captures(),
            output.complete,
        ),
    );
    // Restore cache ownership before closing the reservation. Later submits
    // are serialised outside Device and may then consume the resulting context.
    loan.restore()?;
    if result.is_err() {
        lock_device(&shared)?.resources.report_live_images();
    }
    result
}
