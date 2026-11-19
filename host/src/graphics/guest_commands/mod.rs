//! Guest command-buffer and queue lifetimes. Finished handles own native work;
//! the queue never walks guest draw/state commands.
mod attachments;
mod bindings;
mod buffer;
mod clear;
mod compute;
mod draw_args;
mod events;
mod graphics;
mod queue;
mod raster;
mod render;
mod requirements;
mod state_objects;
mod transfer;
mod vertices;

use super::{
    BootFault, fault,
    native_backend::{Call, DeviceModes, DeviceRef, GuestDevice},
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct State {
    buffers: BTreeMap<u64, buffer::Buffer>,
    lists: BTreeMap<u64, Arc<List>>,
    control_owners: BTreeMap<u64, BTreeSet<u64>>,
    next_handle: u64,
    queues: BTreeMap<u64, queue::Queue>,
    queue_identities: BTreeMap<u32, u64>,
    next_queue_identity: u32,
    syncs: BTreeMap<u64, queue::SyncPoint>,
    events: BTreeMap<u64, events::Event>,
    render: render::Cache,
}

struct List {
    device: DeviceRef,
    requirements: requirements::Requirements,
    programs: Vec<nvn::Program>,
    points: Vec<(usize, Point)>,
    command_bytes: u64,
    bindings: bindings::Patch,
    graphics: graphics::Graphics,
    control: Option<u64>,
}

#[derive(Clone)]
enum Point {
    // These commands apply at a specific queue position, not at record time.
    Fence(queue::SyncPoint),
    Wait(queue::SyncPoint),
}

impl List {
    fn append(&mut self, child: &Self) {
        let offset = self.programs.len();
        self.points.extend(
            child
                .points
                .iter()
                .map(|(at, point)| (at + offset, point.clone())),
        );
        self.programs.extend_from_slice(&child.programs);
    }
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
    if name == "nvnDeviceFinalizeCommandHandle" {
        guest.commands.finalize_handle(call.cpu.x[1])?;
        return Ok(true);
    }
    Ok(false)
}

pub(super) use state_objects::invoke as invoke_state_object;

impl State {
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

fn handles(state: &State, call: &Call<'_>) -> Result<Vec<Arc<List>>, BootFault> {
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
