//! Publish retained native prefixes through the queue reservation while their
//! suffix is prepared without the shared GuestDevice owner or a virtual core.
use super::super::{
    list::{Publication, Publisher, Realization, yield_owner},
    schedule::{Cuts, ReservedWork},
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
    complete: bool,
}

impl Publisher for Stream {
    fn wants_prefix(&self) -> bool {
        self.reservation.wants_prefix()
    }

    fn publish(&mut self, span: Publication<'_>) -> Result<(), BootFault> {
        let commands = span.commands();
        // The accepted job owns a metadata read lease. An empty closing set at
        // admission stays empty until this producer finishes; no full device
        // access is required to check an empty set. Existing closing pools keep
        // the original exact resource query before any fence publication.
        if self.check_closing {
            let guest = lock_preparation_device(&self.owner, "prepare_closing")?;
            Cuts::check_new(commands, &guest.resources)?;
        }
        let programs = commands.programs.len();
        let points = commands.points.len();
        let storage =
            platform::frame_trace::event_enabled("nvn_prefix_accepted").then(|| match &span {
                Publication::Produced(_) => "moved",
                Publication::Borrowed { .. } => "borrowed",
                Publication::Retained(_) => "retained",
            });
        let fragment = self.fragments + 1;
        let (queued, woke_issuer, published_ns) = self.reservation.publish(
            span,
            &mut self.syncs,
            fragment,
            super::super::prefix_trace::issue(self.identity),
        )?;
        self.fragments = fragment;
        self.native_programs += programs;
        if let Some(storage) = storage {
            let reservation = self.reservation.end.trace_key();
            platform::frame_trace::event(
                "nvn_prefix_accepted",
                format_args!(
                    "queue={} queue_identity={} reservation={reservation} fragment={fragment} ordinal={fragment} programs={programs} points={points} publication=inbox storage={storage} queued_fragments={queued} woke_issuer={woke_issuer} published_ns={published_ns:?}",
                    self.address, self.identity,
                ),
            );
        }
        Ok(())
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        platform::frame_trace::event(
            "nvn_submit_stream",
            format_args!(
                "queue={} fragments={} prepared_programs={} complete={}",
                self.address, self.fragments, self.native_programs, self.complete,
            ),
        );
    }
}

pub(in crate::graphics) struct Cancellation(Arc<Reservation>);

impl Cancellation {
    pub(in crate::graphics) fn cancel(self) -> Result<(), BootFault> {
        self.0.cancel()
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

pub(super) fn admit<C, W>(
    prepared: Prepared,
    shared: &SharedDevice,
    address: u64,
    reserve: impl FnOnce(u32) -> Result<Result<C, W>, BootFault>,
) -> Result<Admission<C, W>, BootFault> {
    let _admit =
        platform::frame_trace::Span::begin("nvn_submit_owner", format_args!("queue={address}"));
    let mut guest = lock_device(shared)?;
    let GuestDevice {
        resources: resource_owner,
        device,
        commands,
        ..
    } = &mut *guest;
    let queue = commands
        .queues
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN queue", address)))?;
    let identity = queue.identity;
    let credit = match reserve(identity)? {
        Ok(credit) => credit,
        Err(waiter) => return Ok(Admission::Pending(prepared, waiter)),
    };
    let buffers = resource_owner.buffer_snapshot()?;
    let resources = resource_owner.read_owners()?;
    let native = device.preparation().admit_mappings().map_err(fault)?;
    let check_closing = resource_owner.has_closing_pools();
    let wake = commands.wake.clone();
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
    queue
        .work
        .push_back(Work::Preparing(ReservedWork::new(reservation.clone())));
    // External waits can now retain this accepted producer's exact Issues.
    // Their physical receipts remain unset until the original fence points.
    syncs.accept();
    let context = queue.context.clone();
    let samples = queue.samples.clone();
    commands.pending.insert(address);
    commands.wake.notify();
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
    if platform::frame_trace::selected_guest_capture_active() {
        let mut ids = [0; 16];
        let total = prepared.lists.len();
        let n = total.min(ids.len());
        for (id, list) in ids[..n].iter_mut().zip(&prepared.lists) {
            *id = list.id;
        }
        platform::frame_trace::event(
            "nvn_submit_list_heads",
            format_args!(
                "queue_identity={identity} reservation={} root_count={total} root_ids={:?} complete={}",
                reservation.end.trace_key(),
                &ids[..n],
                n == total,
            ),
        );
    }
    Ok(Admission::Accepted(
        Accepted {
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
        },
        credit,
    ))
}

impl Accepted {
    pub(in crate::graphics) fn cancellation(&self) -> Cancellation {
        Cancellation(self.reservation.clone())
    }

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
    let counts = device.counters();
    let [dense, sparse, vacancies] = counts.coverage;
    let [
        window_lends,
        window_builds,
        row_loans,
        coverage_queries,
        exact_lends,
        row_admissions,
        piece_uses,
        directory_rows,
    ] = counts.windows;
    platform::frame_trace::event(
        "nvn_submit_detached_summary",
        format_args!(
            "queue={address} fragments={} prepared_programs={} resource_captures={} mapping_admissions={} cold_images={} complete={} mapping_dense={dense} mapping_sparse={sparse} mapping_vacancies={vacancies} window_product_lends={window_lends} window_product_builds={window_builds} window_row_loans={row_loans} window_coverage_queries={coverage_queries} window_exact_lends={exact_lends} window_row_admissions={row_admissions} window_piece_uses={piece_uses} window_directory_rows={directory_rows}",
            output.fragments,
            output.native_programs,
            resources.captures(),
            counts.mappings,
            counts.cold_images,
            output.complete,
        ),
    );
    // Issue first drains the successful prefix, then observes this exact
    // failure in FIFO order. A failed end is not an accepted sync result.
    let succeeded = result.is_ok();
    output.reservation.close(result.err())?;
    Ok(succeeded)
}
