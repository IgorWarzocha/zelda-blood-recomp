//! Publish retained native prefixes through the queue reservation while their
//! suffix is prepared without the shared GuestDevice owner or a virtual core.
use super::super::{
    list::{Native, Publisher, Realization, yield_owner},
    schedule::Batch,
    sync::SyncPlan,
};
use super::*;
use crate::graphics::{
    guest_memory::{BufferDirectory, ReadOwners, ReadResources},
    native_backend::{Preparation, SharedDevice, lock_device, lock_preparation_device},
};

struct Stream {
    owner: SharedDevice,
    address: u64,
    identity: u32,
    reservation: Arc<Reservation>,
    syncs: SyncPlan,
    check_closing: bool,
    fragments: usize,
    native_programs: usize,
    issued_programs: usize,
    first_issue_after_programs: Option<usize>,
    complete: bool,
}

impl Publisher for Stream {
    fn publish(&mut self, native: Arc<Native>) -> Result<(), BootFault> {
        // The accepted job owns a metadata read lease. An empty closing set at
        // admission stays empty until this producer finishes; no full device
        // access is required to check an empty set. Existing closing pools keep
        // the original exact resource query before any fence publication.
        if self.check_closing {
            let guest = lock_preparation_device(&self.owner, "prepare_closing")?;
            Batch::check_new(std::slice::from_ref(&native), &guest.resources)?;
        }
        let programs = native.programs.len();
        let points = native.points.len();
        let (fragment, queued, published_ns) = self.reservation.publish(
            native,
            &mut self.syncs,
            super::super::prefix_trace::issue(self.identity),
        )?;
        self.fragments += 1;
        self.native_programs += programs;
        let reservation = self.reservation.end.trace_key();
        platform::frame_trace::event(
            "nvn_prefix_accepted",
            format_args!(
                "queue={} queue_identity={} reservation={reservation} fragment={fragment} ordinal={} programs={programs} points={points} publication=inbox queued_fragments={queued} published_ns={published_ns:?}",
                self.address, self.identity, self.fragments,
            ),
        );
        Ok(())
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
    native: nvn::Preparation,
    address: u64,
    reservation: Arc<Reservation>,
    syncs: SyncPlan,
    modes: crate::graphics::native_backend::DeviceModes,
    check_closing: bool,
    context: Arc<Mutex<Context>>,
    samples: Option<nvn::Samples>,
    identity: u32,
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
    let native = guest.device.preparation().admit_mappings().map_err(fault)?;
    let check_closing = guest.resources.has_closing_pools();
    let wake = guest.commands.wake.clone();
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
    let mut syncs = SyncPlan::capture(&prepared.lists)?;
    let reservation = Reservation::new(wake);
    queue.command_bytes = bytes;
    queue.control_bytes = control;
    queue.work.push_back(Work::Preparing(reservation.clone()));
    // External waits can now retain this accepted producer's exact Issues.
    // Their physical receipts remain unset until the original fence points.
    syncs.accept();
    let context = queue.context.clone();
    let samples = queue.samples.clone();
    let identity = queue.identity;
    guest.commands.pending.insert(address);
    guest.commands.wake.notify();
    platform::frame_trace::event(
        "nvn_submit_admitted",
        format_args!(
            "queue={address} queue_identity={identity} reservation={} lists={} buffer_directory={} buffer_wrappers={}",
            reservation.end.trace_key(),
            prepared.lists.len(),
            buffers.generation(),
            buffers.len(),
        ),
    );
    Ok(Accepted {
        prepared,
        buffers,
        resources,
        native,
        address,
        reservation,
        syncs,
        modes,
        check_closing,
        context,
        samples,
        identity,
    })
}

impl Accepted {
    pub(in crate::graphics) fn queue(&self) -> u32 {
        self.identity
    }

    pub(in crate::graphics) fn reservation_key(&self) -> usize {
        self.reservation.end.trace_key()
    }

    pub(in crate::graphics) async fn issue(
        self,
        shared: SharedDevice,
        actor: &PreparationActor,
    ) -> Result<bool, BootFault> {
        submit(self, shared, actor).await
    }
}

async fn submit(
    accepted: Accepted,
    shared: SharedDevice,
    actor: &PreparationActor,
) -> Result<bool, BootFault> {
    let Accepted {
        prepared,
        buffers,
        resources,
        native,
        address,
        reservation,
        syncs,
        modes,
        check_closing,
        context: context_owner,
        samples,
        identity,
    } = accepted;
    let _realize = platform::frame_trace::Span::begin(
        "nvn_submit_realize",
        format_args!("queue={address} lists={}", prepared.lists.len()),
    );
    // The ready owner runs only this incarnation's current head. Do not hold
    // its context guard across different queues' work or an owned stage wait.
    let mut context = context_owner
        .lock()
        .map_err(|_| fault("NVN preparation context poisoned"))?
        .clone();
    let records = actor.records.clone();
    let scene_enabled = actor.scene_enabled;
    let mut device = Preparation::new(shared.clone(), native);
    let resources = ReadResources::new(resources, buffers);
    let mut output = Stream {
        owner: shared.clone(),
        address,
        identity,
        reservation,
        syncs,
        check_closing,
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
        let mut runtime = Realization {
            queue: identity,
            reservation: output.reservation.end.trace_key(),
            samples: samples.as_ref(),
            values: &prepared.values,
            device: &mut device,
            resources: &resources,
            actor,
            recording_pool: &records,
            modes,
            scene_enabled,
        };
        async {
            for list in &prepared.lists {
                if runtime.preempt() {
                    yield_owner().await;
                }
                let (_, outgoing) = list.realize(&context, &mut runtime, &mut output).await?;
                context = outgoing;
            }
            if !output.syncs.is_empty() {
                return Err(fault("NVN preparation omitted reserved sync actions"));
            }
            *context_owner
                .lock()
                .map_err(|_| fault("NVN preparation context poisoned"))? = context;
            output.complete = true;
            Ok(())
        }
        .await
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
    // Issue first drains the successful prefix, then observes this exact
    // failure in FIFO order. A failed end is not an accepted sync result.
    let succeeded = result.is_ok();
    output.reservation.close(result.err())?;
    Ok(succeeded)
}
