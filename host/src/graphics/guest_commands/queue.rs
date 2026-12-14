//! Six logical NVN queues backed by one native Vulkan device queue.
use super::{
    BootFault, Call, DeviceRef, GuestDevice, State, add,
    capture::RecordedList,
    executor::{self, Cursor, ExecState, StepOutcome},
    fault,
    sync::{self, Issue, SyncPoint},
};
use crate::{
    active,
    graphics::{native_backend::SharedDevice, native_scene::Marker, native_window::PresentJob},
    map::SharedSpace,
};
use platform::fast_hash::{FastHashMap, FastHashSet};
use smallvec::SmallVec;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, RwLock},
};

#[derive(Clone, Default)]
pub(in crate::graphics) struct PresentInbox {
    entries: Arc<Mutex<Vec<(u64, PresentJob, Issue)>>>,
    live_queues: Arc<RwLock<FastHashSet<u64>>>,
}

impl PresentInbox {
    pub(in crate::graphics) fn has_queue(&self, address: u64) -> bool {
        self.live_queues
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&address)
    }

    pub(in crate::graphics) fn push(&self, address: u64, job: PresentJob, end: Issue) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((address, job, end));
    }

    pub(super) fn register_queue(&self, address: u64) {
        self.live_queues
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(address);
    }

    pub(super) fn unregister_queue(&self, address: u64) {
        self.live_queues
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&address);
    }

    pub(super) fn take_all(&self) -> Vec<(u64, PresentJob, Issue)> {
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *entries)
    }
}

pub(super) enum Work {
    Submit {
        cursor: Cursor,
        deferred: FastHashMap<u64, u64>,
        end: Issue,
    },
    PostMarker {
        marker: Marker,
    },
    Wait {
        source: Issue,
        end: Issue,
    },
    WaitHost {
        receipt: nvn::Submission,
    },
    Present {
        job: PresentJob,
        end: Issue,
    },
}

impl Work {
    pub(super) fn end(&self) -> Option<&Issue> {
        match self {
            Self::Submit { end, .. } | Self::Wait { end, .. } | Self::Present { end, .. } => {
                Some(end)
            }
            Self::PostMarker { .. } | Self::WaitHost { .. } => None,
        }
    }
}

pub(super) struct Queue {
    pub samples: Option<nvn::Samples>,
    pub device: DeviceRef,
    pub identity: u32,
    pub tail: Option<nvn::Submission>,
    pub command_bytes: u64,
    pub control_bytes: u64,
    pub exec: ExecState,
    pub record: executor::RecordState,
    pub work: VecDeque<Work>,
}

pub(super) fn fence_parameters(condition: u64, flags: u64) -> Result<(), BootFault> {
    if condition > 1 || flags & !1 != 0 {
        return Err(fault((
            "unsupported NVN fence sync parameters",
            condition,
            flags,
        )));
    }
    Ok(())
}

/// Resolve submitted command list handles and snapshot `*Deferred` pointers
/// outside `owners.gpu`.
pub(in crate::graphics) fn submit_shared(
    lists: &super::ListMap,
    call: &Call<'_>,
) -> Result<(SmallVec<[Arc<RecordedList>; 8]>, FastHashMap<u64, u64>), BootFault> {
    let begin = platform::frame_trace::queue_detail().then(platform::frame_trace::now_ns);
    let selected = super::handles_from_map(lists, call)?;
    let selected_ns = begin.map(|_| platform::frame_trace::now_ns());
    let mut deferred = FastHashMap::default();
    for list in &selected {
        for &addr in &list.deferred_addrs {
            deferred.entry(addr).or_insert_with(|| 0);
        }
    }
    if !deferred.is_empty() {
        for (addr, dst) in &mut deferred {
            *dst = u64::from_le_bytes(call.read_array::<8>(*addr)?);
        }
    }
    if let (Some(begin_ns), Some(selected_ns)) = (begin, selected_ns) {
        let resolved_ns = platform::frame_trace::now_ns();
        platform::frame_trace::event(
            "nvn_list_submit",
            format_args!(
                "queue={} lr={:#x} begin_ns={begin_ns} selected_ns={selected_ns} resolved_ns={resolved_ns} deferred={} count={} handles={}",
                call.cpu.x[0],
                call.cpu.x[30],
                deferred.len(),
                selected.len(),
                super::capture::trace_handles(&selected)
            ),
        );
    }
    Ok((selected, deferred))
}

pub(in crate::graphics) fn enqueue_submit(
    guest: &mut GuestDevice,
    queue_addr: u64,
    lists: SmallVec<[Arc<RecordedList>; 8]>,
    deferred: FastHashMap<u64, u64>,
) -> Result<(), BootFault> {
    let queue = guest.commands.queue_mut(queue_addr)?;
    let mut cmd_bytes = 0u64;
    let mut ctrl_bytes = 0u64;
    for list in &lists {
        if !queue.device.same_device(&list.device) {
            return Err(fault(
                "NVN submitted command list belongs to another device",
            ));
        }
        cmd_bytes = add(cmd_bytes, list.command_bytes)?;
        if list.control.is_some() {
            ctrl_bytes = add(ctrl_bytes, 64)?;
        }
    }
    queue.command_bytes = add(queue.command_bytes, cmd_bytes)?;
    queue.control_bytes = add(queue.control_bytes, ctrl_bytes)?;
    if !lists.is_empty() {
        let end = Issue::pending();
        if platform::frame_trace::queue_detail() {
            platform::frame_trace::event(
                "nvn_enqueue",
                format_args!(
                    "queue={queue_addr} issue={} first={} behind={}",
                    end.trace_id(),
                    lists[0].handle,
                    queue.work.len()
                ),
            );
        }
        queue.work.push_back(Work::Submit {
            cursor: Cursor::new(lists),
            deferred,
            end,
        });
        guest.commands.wake.notify();
    }
    Ok(())
}

pub(super) enum PumpStatus {
    Drained,
    Waiting {
        gpu_or_event: bool,
        wait_receipt: Option<nvn::Submission>,
    },
    Yielded,
}

pub(super) fn pump_queues(
    guest: &mut GuestDevice,
    space: &SharedSpace,
    owner: Option<&SharedDevice>,
) -> Result<PumpStatus, BootFault> {
    guest.commands.drain_present_inbox()?;
    if guest.resources.aliases().has_linear_r8()
        && guest.commands.queues.values().any(|q| !q.work.is_empty())
    {
        let uploads = guest.resources.aliases().collect_changed_linear_r8(space)?;
        if !uploads.is_empty() {
            guest
                .device
                .record_direct(|rec| {
                    for (surface, region, bytes) in &uploads {
                        rec.upload_texture_regions(
                            surface,
                            &[nvn::TextureRegionUpload {
                                region: *region,
                                bytes,
                            }],
                        )?;
                    }
                    Ok(())
                })
                .map_err(fault)?;
        }
    }
    let addrs: SmallVec<[u64; 8]> = guest.commands.queues.keys().copied().collect();
    let mut any_waiting = false;
    let mut gpu_or_event = false;
    let mut wait_receipt: Option<nvn::Submission> = None;

    for _round in 0..64usize {
        let mut round_progress = false;
        any_waiting = false;
        gpu_or_event = false;
        wait_receipt = None;

        for &addr in &addrs {
            if owner.is_some_and(|o| o.has_gpu_waiters()) {
                return Ok(PumpStatus::Yielded);
            }
            let Some(mut queue) = guest.commands.queues.remove(&addr) else {
                continue;
            };
            let step_result: Result<(), BootFault> = (|| {
                while let Some(front) = queue.work.pop_front() {
                    if owner.is_some_and(|o| o.has_gpu_waiters()) {
                        queue.work.push_front(front);
                        return Ok(());
                    }
                    match front {
                        Work::Submit {
                            mut cursor,
                            deferred,
                            end,
                        } => {
                            if platform::frame_trace::queue_detail() {
                                platform::frame_trace::event(
                                    "nvn_execute",
                                    format_args!(
                                        "queue={addr} issue={} after_batch={}",
                                        end.trace_id(),
                                        guest.device.last_submitted()
                                    ),
                                );
                            }
                            queue.exec.next_sample_is_reset = None;
                            match executor::execute_cursor(
                                &mut cursor,
                                guest,
                                &mut queue,
                                &deferred,
                                space,
                                owner,
                            )? {
                                StepOutcome::Done => {
                                    round_progress = true;
                                    let present =
                                        guest.commands.pending_issues.iter().any(|p| p.same(&end));
                                    if !present {
                                        guest.commands.pending_issues.push(end);
                                    }
                                }
                                StepOutcome::SignalYield => {
                                    round_progress = true;
                                    if cursor.peek_ref().is_none() {
                                        let present = guest
                                            .commands
                                            .pending_issues
                                            .iter()
                                            .any(|p| p.same(&end));
                                        if !present {
                                            guest.commands.pending_issues.push(end);
                                        }
                                    } else {
                                        queue.work.push_front(Work::Submit {
                                            cursor,
                                            deferred,
                                            end,
                                        });
                                    }
                                    break;
                                }
                                StepOutcome::WaiterYield => {
                                    round_progress = true;
                                    if cursor.peek_ref().is_none() {
                                        let present = guest
                                            .commands
                                            .pending_issues
                                            .iter()
                                            .any(|p| p.same(&end));
                                        if !present {
                                            guest.commands.pending_issues.push(end);
                                        }
                                    } else {
                                        queue.work.push_front(Work::Submit {
                                            cursor,
                                            deferred,
                                            end,
                                        });
                                    }
                                    return Ok(());
                                }
                                StepOutcome::WaitEvent => {
                                    queue.work.push_front(Work::Submit {
                                        cursor,
                                        deferred,
                                        end,
                                    });
                                    any_waiting = true;
                                    gpu_or_event = true;
                                    break;
                                }
                                StepOutcome::WaitSync => {
                                    queue.work.push_front(Work::Submit {
                                        cursor,
                                        deferred,
                                        end,
                                    });
                                    any_waiting = true;
                                    break;
                                }
                                StepOutcome::WaitSubmission(receipt) => {
                                    queue.work.push_front(Work::Submit {
                                        cursor,
                                        deferred,
                                        end,
                                    });
                                    queue.work.push_front(Work::WaitHost { receipt });
                                }
                                StepOutcome::CameraPending { receipt, marker } => {
                                    round_progress = true;
                                    queue.work.push_front(Work::Submit {
                                        cursor,
                                        deferred,
                                        end,
                                    });
                                    queue.work.push_front(Work::PostMarker { marker });
                                    queue.work.push_front(Work::WaitHost { receipt });
                                }
                            }
                        }
                        Work::PostMarker { marker } => {
                            round_progress = true;
                            if let Some(StepOutcome::CameraPending { receipt, marker }) =
                                executor::run_post_marker(marker, guest, space)?
                            {
                                queue.work.push_front(Work::PostMarker { marker });
                                queue.work.push_front(Work::WaitHost { receipt });
                            }
                        }
                        Work::WaitHost { receipt } => {
                            guest.device.retire().map_err(fault)?;
                            if receipt.completed().map_err(fault)? {
                                round_progress = true;
                            } else {
                                if wait_receipt.is_none() {
                                    wait_receipt = Some(receipt.clone());
                                }
                                queue.work.push_front(Work::WaitHost { receipt });
                                any_waiting = true;
                                gpu_or_event = true;
                                break;
                            }
                        }
                        Work::Wait { source, end } => match source.receipt()? {
                            Some(None) => {
                                round_progress = true;
                                let present =
                                    guest.commands.pending_issues.iter().any(|p| p.same(&end));
                                if !present {
                                    guest.commands.pending_issues.push(end);
                                }
                            }
                            Some(Some(sub)) => {
                                round_progress = true;
                                if !sub.completed().map_err(fault)? {
                                    guest.device.defer_graphics_wait(&sub).map_err(fault)?;
                                }
                                let present =
                                    guest.commands.pending_issues.iter().any(|p| p.same(&end));
                                if !present {
                                    guest.commands.pending_issues.push(end);
                                }
                            }
                            None => {
                                let same_open = guest
                                    .commands
                                    .pending_issues
                                    .iter()
                                    .any(|p| p.same(&source));
                                if same_open {
                                    round_progress = true;
                                    let present =
                                        guest.commands.pending_issues.iter().any(|p| p.same(&end));
                                    if !present {
                                        guest.commands.pending_issues.push(end);
                                    }
                                } else {
                                    queue.work.push_front(Work::Wait { source, end });
                                    any_waiting = true;
                                    break;
                                }
                            }
                        },
                        Work::Present { job, end } => {
                            round_progress = true;
                            let _ = guest.commands.flush_open_batch(&mut guest.device)?;
                            let copy = job.issue(
                                &mut guest.device,
                                &mut guest.renderer,
                                &mut guest.scene,
                                &mut guest.resources,
                                &mut guest.window,
                            )?;
                            if let Some(copy) = copy {
                                queue.tail = Some(copy.clone());
                                let _ = end.publish(Some(copy))?;
                            } else {
                                let _ = end.publish(None)?;
                                return Err(super::BootFault::Stopped {
                                    pc: 0,
                                    stop: kernel::Stop::Process(0),
                                });
                            }
                            break;
                        }
                    }
                }
                Ok(())
            })();
            guest.commands.queues.insert(addr, queue);
            step_result?;
        }

        if !round_progress {
            break;
        }
    }

    let yielded = owner.is_some_and(|o| o.has_gpu_waiters());
    if !yielded {
        let _ = guest.commands.flush_open_batch(&mut guest.device)?;
    }
    if yielded || (!any_waiting && guest.commands.queues.values().any(|q| !q.work.is_empty())) {
        return Ok(PumpStatus::Yielded);
    }
    if any_waiting {
        Ok(PumpStatus::Waiting {
            gpu_or_event,
            wait_receipt,
        })
    } else {
        Ok(PumpStatus::Drained)
    }
}

pub(super) fn flush_queue_sync(
    guest: &mut GuestDevice,
    space: &SharedSpace,
    queue_addr: u64,
) -> Result<(), BootFault> {
    loop {
        match pump_queues(guest, space, None)? {
            PumpStatus::Drained => break,
            PumpStatus::Yielded | PumpStatus::Waiting { .. } => {
                if guest
                    .commands
                    .queues
                    .get(&queue_addr)
                    .is_none_or(|q| q.work.is_empty())
                {
                    break;
                }
                std::thread::yield_now();
            }
        }
    }
    Ok(())
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    if name.starts_with("nvnQueueBuilder") {
        return builder(&guest.commands, call, name);
    }
    let space = active::with_rest(|rest| rest.space.clone());
    match name {
        "nvnQueueInitialize" => {
            if guest.commands.queues.contains_key(&x[0]) {
                return Err(fault(("NVN queue already initialized", x[0])));
            }
            let builder_bytes: [u8; 16] = call.read_array(x[1])?;
            let device_object = u64::from_le_bytes(builder_bytes[..8].try_into().unwrap());
            let owner = guest.device_abi.reference(device_object)?;
            let affinity = u32::from_le_bytes(builder_bytes[12..16].try_into().unwrap());
            if affinity != 0
                && guest
                    .commands
                    .queue_identities
                    .get(&affinity)
                    .is_none_or(|&q| !guest.commands.queues[&q].device.same_device(&owner))
            {
                return Err(fault(
                    "NVN primary queue was retired or belongs to another device",
                ));
            }
            let identity = guest
                .commands
                .next_queue_identity
                .checked_add(1)
                .ok_or_else(|| fault("NVN queue identities exhausted"))?;
            let mut object = [0; 40];
            let samples = guest.device.sample_counter().map_err(fault)?;
            object[..4].copy_from_slice(b"QUEU");
            object[8..16].copy_from_slice(&device_object.to_le_bytes());
            object[32..40].copy_from_slice(&u64::from(identity).to_le_bytes());
            call.write(x[0], &object)?;
            guest.commands.next_queue_identity = identity;
            guest.commands.queue_identities.insert(identity, x[0]);
            guest.commands.present_inbox.register_queue(x[0]);
            guest.commands.queues.insert(
                x[0],
                Queue {
                    samples,
                    device: owner,
                    identity,
                    tail: None,
                    command_bytes: 0,
                    control_bytes: 0,
                    exec: ExecState::default(),
                    record: executor::RecordState::default(),
                    work: VecDeque::new(),
                },
            );
            call.cpu.x[0] = 1;
        }
        "nvnQueueFinalize" | "nvnQueueFinish" => {
            guest.commands.drain_present_inbox()?;
            flush_queue_sync(guest, &space, x[0])?;
            let tail = guest.commands.queue_tail(x[0])?;
            if let Some(tail) = tail
                && !tail.completed().map_err(fault)?
            {
                sync::defer_wait(call, tail, u64::MAX, false)?;
                if name.ends_with("Finish") {
                    return Ok(true);
                }
            }
            if name.ends_with("Finalize") {
                call.write(x[0], &[0; 4])?;
                let retired = guest
                    .commands
                    .queues
                    .remove(&x[0])
                    .expect("finalizing validated queue");
                guest.commands.present_inbox.unregister_queue(x[0]);
                guest.commands.queue_identities.remove(&retired.identity);
            }
        }
        "nvnQueueFlush" => {
            guest.commands.drain_present_inbox()?;
            if guest
                .commands
                .queues
                .get(&x[0])
                .is_some_and(|q| !q.work.is_empty())
            {
                guest.commands.wake.notify();
            } else {
                let _ = guest.commands.flush_open_batch(&mut guest.device)?;
            }
            guest.device.retire().map_err(fault)?;
        }
        "nvnQueueFenceSync" => {
            fence_parameters(x[2], x[3])?;
            guest.commands.drain_present_inbox()?;
            let queue = guest.commands.queue(x[0])?;
            let issue = if let Some(end) = queue.work.iter().rev().find_map(Work::end) {
                end.clone()
            } else if !guest.commands.pending_issues.is_empty() {
                let pending = Issue::pending();
                guest.commands.pending_issues.push(pending.clone());
                pending
            } else {
                Issue::issued(queue.tail.clone())
            };
            issue.trace_sync("queue_fence", x[1], x[30]);
            guest.commands.sync(x[1])?.fence(issue)?;
        }
        "nvnQueueWaitSync" => {
            guest.commands.drain_present_inbox()?;
            let issue = guest.commands.sync(x[1])?.issue()?;
            let queue = guest
                .commands
                .queues
                .get_mut(&x[0])
                .ok_or_else(|| fault(("invalid NVN queue", x[0])))?;
            call.cpu.x[0] = u64::from(issue.is_some());
            if let Some(source) = issue {
                source.trace_sync("queue_wait", x[1], x[30]);
                queue.work.push_back(Work::Wait {
                    source,
                    end: Issue::pending(),
                });
                guest.commands.wake.notify();
            }
        }
        "nvnQueueSubmitCommands" => {
            let (selected, deferred) =
                submit_shared(&guest.commands.recorders.lock().unwrap().lists, call)?;
            enqueue_submit(guest, x[0], selected, deferred)?;
        }
        "nvnQueueGetTotalCommandMemoryUsed" => {
            call.cpu.x[0] = guest.commands.queue(x[0])?.command_bytes;
        }
        "nvnQueueGetTotalControlMemoryUsed" => {
            call.cpu.x[0] = guest.commands.queue(x[0])?.control_bytes;
        }
        "nvnQueueResetMemoryUsageCounts" => {
            let queue = guest.commands.queue_mut(x[0])?;
            queue.command_bytes = 0;
            queue.control_bytes = 0;
        }
        "nvnSyncInitialize" => {
            if guest.commands.syncs.contains_key(&x[0]) {
                return Err(fault(("NVN sync already initialized", x[0])));
            }
            let mut object = [0; 16];
            object[..4].copy_from_slice(b"SYNC");
            call.write(x[0], &object)?;
            guest.commands.syncs.insert(x[0], SyncPoint::default());
            call.cpu.x[0] = 1;
        }
        "nvnSyncFinalize" => {
            let sync = guest.commands.sync(x[0])?;
            call.write(x[0], &[0; 4])?;
            sync.retire()?;
            guest.commands.syncs.remove(&x[0]);
        }
        "nvnSyncWait" => {
            let issue = guest.commands.sync(x[0])?.issue()?;
            if let Some(target) = &issue {
                target.trace_sync("cpu_wait", x[0], x[30]);
            }
            if let Some(target) = &issue
                && target.receipt()?.is_none()
            {
                if guest.commands.pending_issues.iter().any(|p| p.same(target)) {
                    let _ = guest.commands.flush_open_batch(&mut guest.device)?;
                } else {
                    guest.commands.wake.notify();
                }
            }
            sync::sync_wait(call, issue, x[1])?;
        }
        _ => return Ok(false),
    }
    Ok(true)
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
