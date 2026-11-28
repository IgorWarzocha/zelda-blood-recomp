//! Guest command-buffer and queue lifetimes. Finished handles own native work;
//! the queue never walks guest draw/state commands.
mod argument_probe;
mod arguments;
mod attachments;
mod bindings;
mod buffer;
mod clear;
mod compute;
mod context_inputs;
mod counter;
mod draw_args;
mod events;
mod graphics;
mod list;
mod predicate;
pub(super) mod prefix_trace;
mod queue;
mod raster;
mod render;
mod requirements;
mod schedule;
pub(in crate::graphics) use schedule::PoolIssue;
mod state_objects;
mod sync;
pub(super) use sync::Issue as QueueIssue;
mod texture_clear;
mod texture_copy;
mod transfer;
mod vertices;
pub(super) use vertices::vertex_format;
mod worker;

use super::{
    BootFault, fault,
    native_backend::{Call, DeviceModes, DeviceRef, GuestDevice},
};
pub(crate) use buffer::Decline as RecorderDecline;
pub(in crate::graphics) use buffer::{
    RecorderEvent, RecorderOwner, RecorderResources, ScalarOperation, cached_recorder,
    initialize_native, record_native, retain_recorder,
};
use list::List;
pub(super) async fn yield_realizer() {
    list::yield_owner().await;
}
pub(super) use queue::{Accepted, Admission, Cancellation, PreparationActor, Prepared};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
pub(crate) use worker::Worker;

#[derive(Default)]
pub(crate) struct Recorders {
    buffers: BTreeMap<u64, Arc<RecorderOwner>>,
    registry_calls: u64,
    registry_waits: u64,
    recording: buffer::Counts,
    sealed_handles: u64,
    retired_handles: u64,
    lists: BTreeMap<u64, Arc<List>>,
    control_owners: BTreeMap<u64, BTreeSet<u64>>,
    procedures: list::procedures::Registry,
    next_handle: u64,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) recorders: Arc<std::sync::Mutex<Recorders>>,
    queues: BTreeMap<u64, queue::Queue>,
    queue_identities: BTreeMap<u32, u64>,
    next_queue_identity: u32,
    syncs: BTreeMap<u64, sync::SyncPoint>,
    events: BTreeMap<u64, events::Event>,
    event_demands: schedule::EventDemands,
    render: render::Cache,
    render_demand: render::Demand,
    recording_pool: Option<Arc<nvn::RecordingPool>>,
    pending: BTreeSet<u64>,
    wake: Arc<crate::native_threads::Wake>,
}

#[derive(Clone)]
enum Point {
    // These commands apply at a specific queue position, not at record time.
    Fence(sync::SyncPoint),
    Wait(sync::SyncPoint),
    Engine(u8),
    Event(events::Action),
    Scene(Arc<super::native_scene::Marker>),
    SceneWindowDisabled,
    SetRenderCondition(predicate::Condition),
    Conditional {
        test: predicate::Condition,
        programs: usize,
        points: usize,
        scene_window_reference: bool,
        input_plan: Option<super::guest_memory::IssuePlan>,
    },
    ConditionalBatch {
        gates: Arc<[(std::ops::Range<usize>, predicate::Condition)]>,
        setters: Arc<[(usize, predicate::Condition)]>,
        input_plan: Option<super::guest_memory::IssuePlan>,
    },
    Failure(Arc<BootFault>),
}

pub(crate) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    if name.starts_with("nvnQueue") || name.starts_with("nvnSync") {
        return queue::invoke(guest, call, name);
    }
    if name.starts_with("nvnEvent") {
        return events::invoke(guest, call, name);
    }

    Ok(false)
}

pub(super) use state_objects::invoke as invoke_state_object;

pub(super) use buffer::record_local;

pub(in crate::graphics) struct RetiredHandle {
    _list: Arc<List>,
    _procedure: list::procedures::Retirement,
}

impl Recorders {
    pub(in crate::graphics) fn note_registry(&mut self, waited: bool) {
        self.registry_calls += 1;
        self.registry_waits += u64::from(waited);
    }

    pub(in crate::graphics) fn recorder(
        &mut self,
        address: u64,
        waited: bool,
    ) -> Result<Arc<RecorderOwner>, BootFault> {
        self.note_registry(waited);
        self.buffers
            .get(&address)
            .cloned()
            .ok_or_else(|| fault(("invalid NVN command buffer", address)))
    }

    pub(in crate::graphics) fn trace(&self) {
        platform::frame_trace::event(
            "nvn_recording_owners",
            format_args!(
                "registry_calls={} registry_waits={} {} sealed_handles={} retired_handles={} buffers={} lists={} {}",
                self.registry_calls,
                self.registry_waits,
                self.recording,
                self.sealed_handles,
                self.retired_handles,
                self.buffers.len(),
                self.lists.len(),
                self.procedures,
            ),
        );
    }

    pub(in crate::graphics) fn finalize_handle(
        &mut self,
        id: u64,
    ) -> Result<RetiredHandle, BootFault> {
        let list = self
            .lists
            .remove(&id)
            .ok_or_else(|| fault(("invalid NVN command handle", id)))?;
        if let Some(control) = list.control {
            let entries = self
                .control_owners
                .get_mut(&control)
                .expect("published control owner");
            entries.remove(&id);
            if entries.is_empty() {
                self.control_owners.remove(&control);
            }
        }
        self.retired_handles += 1;
        let retired = self.procedures.retire(id, &list);
        Ok(RetiredHandle {
            _list: list,
            _procedure: retired,
        })
    }
}

fn count(raw: u64, max: usize) -> Result<usize, BootFault> {
    arguments::count(raw, max).map_err(arguments::Invalid::fault)
}

pub(in crate::graphics) fn validate_handles(
    state: &Recorders,
    call: &Call<'_>,
) -> Result<(), BootFault> {
    handles(state, call).map(|_| ())
}

fn handles(state: &Recorders, call: &Call<'_>) -> Result<Vec<Arc<List>>, BootFault> {
    let n = count(call.cpu.x[1], 65536)?;
    if n == 0 {
        return Ok(Vec::new());
    }
    call.read(call.cpu.x[2], n * 8)?
        .chunks_exact(8)
        .map(|bytes| {
            let handle = u64::from_le_bytes(bytes.try_into().unwrap());
            state
                .lists
                .get(&handle)
                .cloned()
                .ok_or_else(|| fault(("invalid NVN command handle", handle)))
        })
        .collect()
}

fn add(address: u64, offset: u64) -> Result<u64, BootFault> {
    arguments::add(address, offset).map_err(arguments::Invalid::fault)
}
