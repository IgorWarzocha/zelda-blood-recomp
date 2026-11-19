use super::list::{Context, Realize};
use super::{BootFault, Call, DeviceRef, GuestDevice, List, Point, State, add, fault, handles};
use crate::graphics::guest_memory::Resources;
use std::borrow::Cow;
use std::sync::{Arc, Mutex};

pub(super) struct Queue {
    tail: Option<nvn::Submission>,
    identity: u32,
    device: DeviceRef,
    command_bytes: u64,
    control_bytes: u64,
    context: Context,
    engine: u8,
    engine_barrier: Option<nvn::Program>,
}

#[derive(Clone, Default)]
enum Sync {
    #[default]
    Unfenced,
    Fenced(Option<nvn::Submission>),
    Retired,
}

#[derive(Clone, Default)]
pub(super) struct SyncPoint(Arc<Mutex<Sync>>);

impl SyncPoint {
    fn status(&self) -> Result<Sync, BootFault> {
        match &*self.0.lock().map_err(|_| fault("poisoned NVN sync"))? {
            Sync::Retired => Err(fault("NVN command refers to a finalized sync")),
            sync => Ok(sync.clone()),
        }
    }
    fn fence(&self, receipt: Option<nvn::Submission>) -> Result<(), BootFault> {
        let mut sync = self.0.lock().map_err(|_| fault("poisoned NVN sync"))?;
        if matches!(*sync, Sync::Retired) {
            return Err(fault("NVN command fences a finalized sync"));
        }
        *sync = Sync::Fenced(receipt);
        Ok(())
    }
    fn retire(&self) -> Result<(), BootFault> {
        *self.0.lock().map_err(|_| fault("poisoned NVN sync"))? = Sync::Retired;
        Ok(())
    }
}

impl State {
    fn queue(&self, queue: u64) -> Result<&Queue, BootFault> {
        self.queues
            .get(&queue)
            .ok_or_else(|| fault(("invalid NVN queue", queue)))
    }
    fn sync(&self, sync: u64) -> Result<&SyncPoint, BootFault> {
        self.syncs
            .get(&sync)
            .ok_or_else(|| fault(("invalid NVN sync", sync)))
    }
    pub(crate) fn queue_tail(&self, queue: u64) -> Result<Option<nvn::Submission>, BootFault> {
        Ok(self.queue(queue)?.tail.clone())
    }
    pub(crate) fn queue_tail_mut(
        &mut self,
        queue: u64,
    ) -> Result<&mut Option<nvn::Submission>, BootFault> {
        self.queues
            .get_mut(&queue)
            .map(|queue| &mut queue.tail)
            .ok_or_else(|| fault(("invalid NVN queue", queue)))
    }
    pub(crate) fn sync_fence(
        &mut self,
        sync: u64,
        submitted: Option<nvn::Submission>,
    ) -> Result<(), BootFault> {
        self.sync(sync)?.fence(submitted)
    }
}

pub(super) fn fence_parameters(condition: u64, flags: u64) -> Result<(), BootFault> {
    if condition > 1 || flags & !1 != 0 {
        return Err(fault(("invalid NVN fence parameters", condition, flags)));
    }
    Ok(())
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let state = &mut guest.commands;
    let device = &mut guest.device;
    let x = call.cpu.x;
    if name.starts_with("nvnQueueBuilder") {
        return builder(state, call, name);
    }
    match name {
        "nvnQueueInitialize" => {
            if state.queues.contains_key(&x[0]) {
                return Err(fault(("NVN queue already initialized", x[0])));
            }
            let builder: [u8; 16] = call.read_array(x[1])?;
            let device_object = u64::from_le_bytes(builder[..8].try_into().unwrap());
            let owner = guest.device_abi.reference(device_object)?;
            let affinity = u32::from_le_bytes(builder[12..16].try_into().unwrap());
            if affinity != 0
                && state
                    .queue_identities
                    .get(&affinity)
                    .is_none_or(|&queue| !state.queues[&queue].device.same_device(&owner))
            {
                return Err(fault(
                    "NVN primary queue was retired or belongs to another device",
                ));
            }
            // Each admitted affinity resolves to the same physical Vulkan queue.
            // The logical queue still owns independent state and a separate tail.
            let identity = state
                .next_queue_identity
                .checked_add(1)
                .ok_or_else(|| fault("NVN queue identities exhausted"))?;
            let mut object = [0; 40];
            object[..4].copy_from_slice(b"QUEU");
            object[8..16].copy_from_slice(&device_object.to_le_bytes());
            object[32..40].copy_from_slice(&u64::from(identity).to_le_bytes());
            call.write(x[0], &object)?;
            state.next_queue_identity = identity;
            state.queue_identities.insert(identity, x[0]);
            state.queues.insert(
                x[0],
                Queue {
                    device: owner,
                    identity,
                    tail: None,
                    command_bytes: 0,
                    control_bytes: 0,
                    context: Context::default(),
                    engine: 0,
                    engine_barrier: None,
                },
            );
            call.cpu.x[0] = 1;
        }
        "nvnQueueFinalize" | "nvnQueueFinish" => {
            if let Some(tail) = state.queue_tail(x[0])? {
                if !tail.completed().map_err(fault)? {
                    defer_wait(call, tail, u64::MAX, false)?;
                }
            }
            if name.ends_with("Finalize") {
                call.write(x[0], &[0; 4])?;
                let retired = state
                    .queues
                    .remove(&x[0])
                    .expect("finalizing validated queue");
                state.queue_identities.remove(&retired.identity);
            }
        }
        "nvnQueueFlush" => {
            state.queue(x[0])?;
            // Submit accepts the actual command buffers before returning.
            device.retire().map_err(fault)?;
        }
        "nvnQueueSubmitCommands" => {
            let lists = handles(state, call)?;
            let queue = state
                .queues
                .get_mut(&x[0])
                .ok_or_else(|| fault(("invalid NVN queue", x[0])))?;
            let modes = queue.device.modes()?;
            submit(
                queue,
                &mut Realize {
                    device,
                    resources: &mut guest.resources,
                    shaders: &mut guest.shaders,
                    render: &mut state.render,
                    modes,
                },
                &lists,
            )?;
        }
        "nvnQueueFenceSync" => {
            fence_parameters(x[2], x[3])?;
            state.sync_fence(x[1], state.queue_tail(x[0])?)?;
        }
        "nvnQueueWaitSync" => {
            let sync = state.sync(x[1])?.status()?;
            let tail = state.queue_tail_mut(x[0])?;
            call.cpu.x[0] = match sync {
                Sync::Unfenced => 0,
                Sync::Fenced(receipt) => {
                    if let Some(receipt) = receipt {
                        let submitted = device.queue_wait(&receipt).map_err(fault)?;
                        *tail = Some(submitted);
                    }
                    1
                }
                Sync::Retired => unreachable!(),
            };
        }
        "nvnQueueGetTotalCommandMemoryUsed" => call.cpu.x[0] = state.queue(x[0])?.command_bytes,
        "nvnQueueGetTotalControlMemoryUsed" => call.cpu.x[0] = state.queue(x[0])?.control_bytes,
        "nvnQueueResetMemoryUsageCounts" => {
            state.queue(x[0])?;
            let queue = state.queues.get_mut(&x[0]).unwrap();
            queue.command_bytes = 0;
            queue.control_bytes = 0;
        }
        "nvnSyncInitialize" => {
            if state.syncs.contains_key(&x[0]) {
                return Err(fault(("NVN sync already initialized", x[0])));
            }
            let mut object = [0; 16];
            object[..4].copy_from_slice(b"SYNC");
            call.write(x[0], &object)?;
            state.syncs.insert(x[0], SyncPoint::default());
            call.cpu.x[0] = 1;
        }
        "nvnSyncFinalize" => {
            let sync = state.sync(x[0])?;
            call.write(x[0], &[0; 4])?;
            sync.retire()?;
            state.syncs.remove(&x[0]);
        }
        "nvnSyncWait" => {
            call.cpu.x[0] = match state.sync(x[0])?.status()? {
                Sync::Unfenced => 2,
                Sync::Fenced(None) => 0,
                Sync::Fenced(Some(receipt)) if receipt.completed().map_err(fault)? => 0,
                Sync::Fenced(Some(_)) if x[1] == 0 => 2,
                Sync::Fenced(Some(receipt)) => {
                    defer_wait(call, receipt, x[1], true)?;
                    return Ok(true);
                }
                Sync::Retired => unreachable!(),
            };
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn defer_wait(
    call: &mut Call<'_>,
    receipt: nvn::Submission,
    timeout: u64,
    returns_status: bool,
) -> Result<(), BootFault> {
    call.defer_host(move || {
        let completed = receipt.wait_timeout(timeout).map_err(fault)?;
        if returns_status {
            Ok(Some(if completed { 1 } else { 2 }))
        } else if completed {
            Ok(None)
        } else {
            Err(fault("NVN queue finish did not complete"))
        }
    })
}

fn builder(state: &State, call: &mut Call<'_>, name: &str) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let read64 = |offset| -> Result<u64, BootFault> {
        Ok(u64::from_le_bytes(
            call.read(add(x[0], offset)?, 8)?.try_into().unwrap(),
        ))
    };
    let write64 = |offset, value: u64| call.write(add(x[0], offset)?, &value.to_le_bytes());
    let result = match name {
        "nvnQueueBuilderSetDefaults" => {
            let mut bytes = [0u8; 64];
            bytes[..8].copy_from_slice(&call.read(x[0], 8)?);
            for (offset, value) in [(16, 65536u64), (24, 262144), (32, 16384), (40, 4096)] {
                bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
            }
            call.write(x[0], &bytes)?;
            None
        }
        "nvnQueueBuilderSetFlags" => {
            call.write(add(x[0], 8)?, &(x[1] as u32).to_le_bytes())?;
            None
        }
        "nvnQueueBuilderSetPrimaryQueue" => {
            let identity = if x[1] == 0 {
                0
            } else {
                state.queue(x[1])?.identity
            };
            call.write(add(x[0], 12)?, &identity.to_le_bytes())?;
            None
        }
        "nvnQueueBuilderGetFlags" => Some(u64::from(u32::from_le_bytes(
            call.read(add(x[0], 8)?, 4)?.try_into().unwrap(),
        ))),
        "nvnQueueBuilderSetQueueMemory" => {
            let mut bytes = [0; 16];
            bytes[..8].copy_from_slice(&x[1].to_le_bytes());
            bytes[8..].copy_from_slice(&x[2].to_le_bytes());
            call.write(add(x[0], 48)?, &bytes)?;
            None
        }
        "nvnQueueBuilderGetQueueMemorySize" => {
            Some(add(add(add(read64(16)?, read64(24)?)?, read64(32)?)?, 4095)? & !4095)
        }
        "nvnQueueBuilderGetMemory" => Some(read64(48)?),
        "nvnQueueBuilderGetMemorySize" => Some(read64(56)?),
        _ => {
            let Some(field) = name.strip_prefix("nvnQueueBuilder") else {
                return Ok(false);
            };
            let (write, field) = if let Some(field) = field.strip_prefix("Set") {
                (true, field)
            } else if let Some(field) = field.strip_prefix("Get") {
                (false, field)
            } else {
                return Ok(false);
            };
            let offset = match field {
                "Device" => 0,
                "CommandMemorySize" => 16,
                "ComputeMemorySize" => 24,
                "ControlMemorySize" => 32,
                "CommandFlushThreshold" => 40,
                _ => return Ok(false),
            };
            if write {
                write64(offset, x[1])?;
                None
            } else {
                Some(read64(offset)?)
            }
        }
    };
    if let Some(result) = result {
        call.cpu.x[0] = result;
    }
    Ok(true)
}

fn submit(
    queue: &mut Queue,
    owner: &mut Realize<'_>,
    lists: &[Arc<List>],
) -> Result<(), BootFault> {
    let mut bytes = queue.command_bytes;
    let mut context = queue.context.clone();
    let mut realized = Vec::with_capacity(lists.len());
    for list in lists {
        if !queue.device.same_device(&list.device) {
            return Err(fault(
                "submitted NVN command list belongs to another device",
            ));
        }
        bytes = add(bytes, list.command_bytes)?;
        let (native, outgoing) = list.realize(&context, owner)?;
        realized.push(native);
        context = outgoing;
    }
    let control_bytes = add(queue.control_bytes, lists.len() as u64 * 64)?;
    let mut native = Cow::Borrowed(&[][..]);
    for list in &realized {
        let mut start = 0;
        for (end, point) in &list.points {
            append(&mut native, &list.programs[start..*end]);
            start = *end;
            match point {
                Point::Fence(sync) => {
                    accept(queue, owner.resources, owner.device, &native)?;
                    native = Cow::Borrowed(&[]);
                    sync.fence(queue.tail.clone())?;
                }
                Point::Wait(sync) => {
                    if let Sync::Fenced(Some(receipt)) = sync.status()? {
                        accept(queue, owner.resources, owner.device, &native)?;
                        native = Cow::Borrowed(&[]);
                        queue.tail = Some(owner.device.queue_wait(&receipt).map_err(fault)?);
                    }
                }
                Point::Engine(engine) if *engine != queue.engine => {
                    let barrier = if let Some(barrier) = &queue.engine_barrier {
                        barrier
                    } else {
                        queue.engine_barrier.insert(
                            owner
                                .device
                                .compile(|r| {
                                    r.barrier();
                                    Ok(())
                                })
                                .map_err(fault)?,
                        )
                    };
                    native.to_mut().push(barrier.clone());
                    queue.engine = *engine;
                }
                Point::Engine(_) => {}
            }
        }
        append(&mut native, &list.programs[start..]);
    }
    accept(queue, owner.resources, owner.device, &native)?;
    queue.context = context;
    queue.command_bytes = bytes;
    queue.control_bytes = control_bytes;
    Ok(())
}

fn append<'a>(batch: &mut Cow<'a, [nvn::Program]>, programs: &'a [nvn::Program]) {
    if programs.is_empty() {
        return;
    }
    if batch.is_empty() {
        *batch = Cow::Borrowed(programs);
    } else {
        batch.to_mut().extend_from_slice(programs);
    }
}

fn accept(
    queue: &mut Queue,
    resources: &mut Resources,
    device: &mut nvn::Device,
    programs: &[nvn::Program],
) -> Result<(), BootFault> {
    if !programs.is_empty() {
        queue.tail = Some(resources.submit(device, programs)?);
    }
    Ok(())
}
