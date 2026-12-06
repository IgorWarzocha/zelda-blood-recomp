use super::{
    BootFault, Call, DeviceRef, GuestDevice, List, State, add, fault,
    list::Context,
    schedule::{self, Work},
    sync::{self, Issue, SyncPoint},
};
use crate::active;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
mod actor {
    //! Queue continuations borrow the same reusable products for runnable actions.
    use super::super::list::Caches;
    use super::*;
    use crate::graphics::native_backend::{SharedDevice, lock_preparation_device};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Clone)]
    pub(in crate::graphics) struct PreparationActor {
        pub(in crate::graphics::guest_commands) caches: Arc<Caches>,
        pub(super) records: Arc<nvn::RecordingPool>,
        pub(super) scene_enabled: bool,
        frozen: Arc<AtomicBool>,
    }

    impl PreparationActor {
        pub(in crate::graphics) fn new(
            owner: &SharedDevice,
            frozen: Arc<AtomicBool>,
        ) -> Result<Self, BootFault> {
            let mut guest = lock_preparation_device(owner, "prepare_start")?;
            let scene_enabled = guest.scene.is_some();
            let preparation = guest.device.preparation();
            let state = &mut guest.commands;
            if state.recording_pool.is_none() {
                let wake = state.wake.clone();
                state.recording_pool = Some(Arc::new(
                    nvn::RecordingPool::start(&preparation, move || wake.notify())
                        .map_err(fault)?,
                ));
            }
            let records = state.recording_pool.as_ref().unwrap().clone();
            state.render_demand = state.render.demand();
            let render = std::mem::take(&mut state.render);
            let shaders = guest.shaders.take_preparation();
            Ok(Self {
                caches: Arc::new(Caches { render, shaders }),
                records,
                scene_enabled,
                frozen,
            })
        }

        pub(in crate::graphics) fn frozen(&self) -> bool {
            self.frozen.load(Ordering::Acquire)
        }

        /// Nonjoining close after native issue retires. Original owner drops join
        /// entered jobs after suspended continuations release their receipts.
        pub(in crate::graphics) fn cancel(&self) {
            self.caches.shaders.cancel_compilation();
            self.caches.render.cancel_preparation();
        }
    }
}
pub(in crate::graphics) use actor::PreparationActor;
mod reservation;
mod stream;
pub(super) use reservation::{IssueSpan, Published, ReadyRun, Reservation};
pub(in crate::graphics) use stream::{Accepted, Cancellation};

#[derive(Clone, Default)]
pub(in crate::graphics) struct PresentInbox {
    entries: Arc<Mutex<Vec<(u64, super::super::native_window::PresentJob, Issue)>>>,
    live_queues: Arc<std::sync::RwLock<platform::fast_hash::FastHashSet<u64>>>,
}

impl PresentInbox {
    pub(in crate::graphics) fn has_queue(&self, address: u64) -> bool {
        self.live_queues
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&address)
    }

    pub(in crate::graphics) fn push(
        &self,
        address: u64,
        job: super::super::native_window::PresentJob,
        end: Issue,
    ) -> Result<(), BootFault> {
        self.entries
            .lock()
            .map_err(|_| fault("NVN present inbox poisoned"))?
            .push((address, job, end));
        Ok(())
    }

    fn register_queue(&self, address: u64) {
        self.live_queues
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(address);
    }

    fn unregister_queue(&self, address: u64) {
        self.live_queues
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&address);
    }

    fn take(
        &self,
    ) -> Result<Vec<(u64, super::super::native_window::PresentJob, Issue)>, BootFault> {
        let mut entries = self
            .entries
            .lock()
            .map_err(|_| fault("NVN present inbox poisoned"))?;
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        Ok(std::mem::take(&mut *entries))
    }
}

pub(super) struct Queue {
    samples: Option<nvn::Samples>,
    pub(super) address: u64,
    pub(super) tail: Option<nvn::Submission>,
    pub(super) identity: u32,
    device: DeviceRef,
    command_bytes: u64,
    control_bytes: u64,
    context: Arc<Mutex<Context>>,
    pub(super) engine: u8,
    pub(super) work: VecDeque<Work>,
    pub(super) event_wait: schedule::DelayedWait,
}

/// A weak original context owner distinguishes queue incarnations without
/// retaining the queued work or treating a diagnostic number as permission.
pub(super) struct SelectedQueue(std::sync::Weak<Mutex<Context>>);

impl Queue {
    pub(super) fn selection(&self) -> SelectedQueue {
        SelectedQueue(Arc::downgrade(&self.context))
    }

    pub(super) fn selected_by(&self, selected: &SelectedQueue) -> bool {
        std::ptr::eq(Arc::as_ptr(&self.context), selected.0.as_ptr())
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
    pub(in crate::graphics) fn drain_present_inbox(&mut self) -> Result<(), BootFault> {
        let entries = self.present_inbox.take()?;
        for (address, job, end) in entries {
            self.enqueue_present(address, job, end)?;
        }
        Ok(())
    }

    pub(in crate::graphics) fn wake_handle(&self) -> Arc<crate::native_threads::Wake> {
        self.wake.clone()
    }

    pub(crate) fn queue_tail(&self, queue: u64) -> Result<Option<nvn::Submission>, BootFault> {
        let q = self.queue(queue)?;
        if !q.work.is_empty() || self.batch.has_queue(queue) {
            return Err(fault("NVN queue has an unissued logical suffix"));
        }
        Ok(q.tail.clone())
    }

    pub(crate) fn record_present_copy(
        &mut self,
        queue: u64,
        copy: nvn::Submission,
    ) -> Result<(), BootFault> {
        self.drain_present_inbox()?;
        let has_batch = self.batch.has_queue(queue);
        let q = self
            .queues
            .get_mut(&queue)
            .ok_or_else(|| fault("invalid NVN present queue"))?;
        if !q.work.is_empty() || has_batch {
            return Err(fault("NVN present before unissued commands"));
        }
        q.tail = Some(copy);
        Ok(())
    }

    pub(crate) fn sync_fence(&mut self, sync: u64, issue: Issue) -> Result<(), BootFault> {
        self.sync(sync)?.fence(issue)
    }

    pub(in crate::graphics) fn enqueue_present(
        &mut self,
        address: u64,
        job: super::super::native_window::PresentJob,
        end: Issue,
    ) -> Result<(), BootFault> {
        let queue = self
            .queues
            .get_mut(&address)
            .ok_or_else(|| fault(("invalid NVN present queue", address)))?;
        platform::frame_trace::event(
            "nvn_queued_present",
            format_args!(
                "edge=admit queue_identity={} issue={} predecessors={}",
                queue.identity,
                end.trace_key(),
                queue.work.len()
            ),
        );
        queue.work.push_back(Work::Present {
            job: Some(Box::new(job)),
            end,
        });
        self.pending.insert(address);
        self.wake.notify();
        Ok(())
    }

    pub(crate) fn defer_queue_issue(
        &self,
        call: &mut Call<'_>,
        address: u64,
    ) -> Result<bool, BootFault> {
        if let Some(work) = self.queue(address)?.work.back() {
            work.end().defer_issue(call)?;
            return Ok(true);
        }
        Ok(false)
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
            let samples = device.sample_counter().map_err(fault)?;
            object[..4].copy_from_slice(b"QUEU");
            object[8..16].copy_from_slice(&device_object.to_le_bytes());
            object[32..40].copy_from_slice(&u64::from(identity).to_le_bytes());
            call.write(x[0], &object)?;
            state.next_queue_identity = identity;
            state.queue_identities.insert(identity, x[0]);
            state.present_inbox.register_queue(x[0]);
            state.queues.insert(
                x[0],
                Queue {
                    samples,
                    address: x[0],
                    device: owner,
                    identity,
                    tail: None,
                    command_bytes: 0,
                    control_bytes: 0,
                    context: Arc::default(),
                    engine: 0,
                    work: VecDeque::new(),
                    event_wait: schedule::DelayedWait::default(),
                },
            );
            call.cpu.x[0] = 1;
        }
        "nvnQueueFinalize" | "nvnQueueFinish" => {
            state.drain_present_inbox()?;
            if let Some(work) = state.queue(x[0])?.work.back() {
                if name.ends_with("Finalize") {
                    work.end().defer_issue(call)?;
                } else {
                    work.end().defer_completion(call)?;
                }
                return Ok(true);
            }
            if state.batch.has_queue(x[0]) {
                let (space, progress) = active::with_rest(|rest| {
                    (rest.space.clone(), rest.workers.graphics_progress().clone())
                });
                schedule::flush_queue(guest, &space, &progress, x[0], "queue-finish")?;
            }
            let state = &mut guest.commands;
            if let Some(tail) = state.queue_tail(x[0])? {
                if !tail.completed().map_err(fault)? {
                    sync::defer_wait(call, tail, u64::MAX, false)?;
                }
            }
            if name.ends_with("Finalize") {
                call.write(x[0], &[0; 4])?;
                let retired = state
                    .queues
                    .remove(&x[0])
                    .expect("finalizing validated queue");
                state.present_inbox.unregister_queue(x[0]);
                state.queue_identities.remove(&retired.identity);
                state.event_demands.clear(retired.identity);
            }
        }
        "nvnQueueFlush" => {
            state.drain_present_inbox()?;
            if state.batch.has_queue(x[0]) {
                let (space, progress) = active::with_rest(|rest| {
                    (rest.space.clone(), rest.workers.graphics_progress().clone())
                });
                schedule::flush_queue(guest, &space, &progress, x[0], "queue-flush")?;
            }
            // Submission already reserved its logical order. Reap completed
            // physical work without draining a pending preparation or event.
            guest.device.retire().map_err(fault)?;
        }
        "nvnQueueFenceSync" => {
            fence_parameters(x[2], x[3])?;
            state.drain_present_inbox()?;
            let has_batch = state.batch.has_queue(x[0]);
            let queue = state.queue(x[0])?;
            let issue = if let Some(work) = queue.work.back() {
                work.end().clone()
            } else if has_batch {
                let pending = Issue::pending();
                state.batch.push_observed_end(x[0], pending.clone());
                pending
            } else {
                Issue::issued(queue.tail.clone())
            };
            state.sync(x[1])?.fence(issue)?;
        }
        "nvnQueueWaitSync" => {
            state.drain_present_inbox()?;
            let issue = state.sync(x[1])?.issue()?;
            let queue = state
                .queues
                .get_mut(&x[0])
                .ok_or_else(|| fault(("invalid NVN queue", x[0])))?;
            call.cpu.x[0] = u64::from(issue.is_some());
            if let Some(source) = issue {
                queue.work.push_back(Work::Wait {
                    source,
                    end: Issue::pending(),
                });
                wake_queue(guest, x[0])?;
            }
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
            let issue = state.sync(x[0])?.issue()?;
            if let Some(target) = &issue
                && target.receipt()?.is_none()
            {
                let (space, progress) = active::with_rest(|rest| {
                    (rest.space.clone(), rest.workers.graphics_progress().clone())
                });
                schedule::flush_for_issue(guest, &space, &progress, target)?;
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

pub(in crate::graphics) struct Prepared {
    lists: smallvec::SmallVec<[Arc<List>; 8]>,
    values: std::collections::BTreeMap<u64, u64>,
}

pub(in crate::graphics) struct SelectedLists(smallvec::SmallVec<[Arc<List>; 8]>);

/// A capacity decline preserves the original captured input without reserving
/// queue position, synchronisation or native resource owners.
pub(in crate::graphics) enum Admission<C, W> {
    Accepted(Accepted, C),
    Pending(Prepared, W),
}

impl Prepared {
    pub(in crate::graphics) fn select(
        lists: &super::ListMap,
        call: &Call<'_>,
    ) -> Result<SelectedLists, BootFault> {
        super::handles_from_map(lists, call).map(SelectedLists)
    }

    pub(in crate::graphics) fn admit<C, W>(
        self,
        owner: &crate::graphics::native_backend::SharedDevice,
        address: u64,
        reserve: impl FnOnce(u32) -> Result<Result<C, W>, BootFault>,
    ) -> Result<Admission<C, W>, BootFault> {
        stream::admit(self, owner, address, reserve)
    }
}

impl SelectedLists {
    pub(in crate::graphics) fn snapshot(self, call: &mut Call<'_>) -> Result<Prepared, BootFault> {
        // Recording collects every deferred symbol and includes each retained
        // child's source set. Keep these original reads, even if a later
        // binding shadows the value. Only this completed snapshot admits work.
        let mut values = std::collections::BTreeMap::new();
        for list in &self.0 {
            for &at in &*list.sources {
                if let std::collections::btree_map::Entry::Vacant(e) = values.entry(at) {
                    e.insert(u64::from_le_bytes(call.observe_array(at)?));
                }
            }
        }
        Ok(Prepared {
            lists: self.0,
            values,
        })
    }
}

fn wake_queue(guest: &mut GuestDevice, address: u64) -> Result<(), BootFault> {
    if guest.commands.pending.insert(address) {
        let (space, progress) = active::with_rest(|rest| {
            (rest.space.clone(), rest.workers.graphics_progress().clone())
        });
        // Ready work is issued directly; a blocked suffix stays owned by the
        // queue worker. Never hold a guest CPU call behind an event predicate.
        schedule::pump_one(guest, &space, &progress, address)?;
        if guest.commands.pending.contains(&address) {
            guest.commands.wake.notify();
        }
    }
    Ok(())
}
