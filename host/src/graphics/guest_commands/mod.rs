//! Guest command-buffer and queue lifetimes. Finished handles own native work;
//! the queue never walks guest draw/state commands.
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
mod queue;
mod raster;
mod render;
mod requirements;
mod schedule;
pub(in crate::graphics) use schedule::PoolIssue;
mod state_objects;
mod sync;
mod texture_clear;
mod texture_copy;
mod transfer;
mod vertices;
mod worker;

use super::{
    BootFault, fault,
    native_backend::{Call, DeviceModes, DeviceRef, GuestDevice},
};
use list::List;
pub(super) use queue::{Accepted, PreparationActor, Prepared};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
pub(crate) use worker::Worker;

#[derive(Default)]
pub(crate) struct Recorders {
    buffers: BTreeMap<u64, buffer::Buffer>,
    lists: BTreeMap<u64, Arc<List>>,
    control_owners: BTreeMap<u64, BTreeSet<u64>>,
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
    Pipeline(Arc<list::Pending>),
    Conditional {
        test: predicate::Condition,
        programs: usize,
        points: usize,
        scene_window_reference: bool,
    },
    Failure(Arc<BootFault>),
}

pub(crate) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    if name.starts_with("nvnCommandBuffer") {
        return buffer::invoke(guest, call, name);
    }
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

impl Recorders {
    fn finalize_handle(&mut self, id: u64) -> Result<(), BootFault> {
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
        Ok(())
    }
}

fn count(raw: u64, max: usize) -> Result<usize, BootFault> {
    usize::try_from(raw as i32)
        .ok()
        .filter(|&count| count <= max)
        .ok_or_else(|| fault(("invalid NVN entry count", raw, max)))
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
    address
        .checked_add(offset)
        .ok_or_else(|| fault("NVN address overflow"))
}
