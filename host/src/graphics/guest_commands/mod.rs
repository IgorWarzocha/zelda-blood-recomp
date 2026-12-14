//! Guest NVN command-buffer capture, queue execution, syncs, and events.
mod arguments {
    use super::{BootFault, fault};
    use crate::graphics::guest_shaders::Range;

    #[derive(Clone, Copy)]
    pub(super) enum Invalid {
        Count(u64, usize),
        Overflow,
        UniformSize,
        Scalar(&'static str),
        Counter(&'static str, u64),
        Predicate(u32, u64),
    }

    impl Invalid {
        pub(super) fn fault(self) -> BootFault {
            match self {
                Self::Count(raw, max) => fault(("invalid NVN entry count", raw, max)),
                Self::Overflow => fault("NVN address overflow"),
                Self::UniformSize => fault("NVN uniform buffer exceeds the 64 KiB limit"),
                Self::Scalar(reason) => fault(reason),
                Self::Counter(reason, value) => fault((reason, value)),
                Self::Predicate(compare, address) => {
                    fault(("invalid render predicate", compare, address))
                }
            }
        }
    }

    pub(super) fn count(raw: u64, max: usize) -> Result<usize, Invalid> {
        usize::try_from(raw as i32)
            .ok()
            .filter(|&n| n <= max)
            .ok_or(Invalid::Count(raw, max))
    }

    pub(super) fn add(address: u64, offset: u64) -> Result<u64, Invalid> {
        address.checked_add(offset).ok_or(Invalid::Overflow)
    }

    pub(super) fn buffer(address: u64, size: u64, uniform: bool) -> Result<Range, Invalid> {
        let size = if uniform {
            let size = add(size, 255)? & !255;
            if size > 65536 {
                return Err(Invalid::UniformSize);
            }
            size
        } else {
            size
        };
        add(address, size)?;
        Ok(Range { address, size })
    }
}

mod attachments;
mod capture;
mod clear;
mod draw_args;
mod events;
mod executor;
mod graphics;
mod prep_pool;
mod queue;
mod raster;
mod render;
mod scalar;
mod state_objects;
mod sync;
mod texture_clear;
mod texture_copy;
mod vertices;
mod worker;

use super::{
    BootFault, fault,
    native_backend::{Call, DeviceRef, GuestDevice},
};
pub(in crate::graphics) use capture::RecordedList;
pub(in crate::graphics) use capture::{
    LocalOp, RecorderEvent, RecorderOwner, RecorderResources, initialize_native_shared,
    offload_drop, record_event, record_local, record_native,
};
pub(in crate::graphics) use events::{SharedEvents, try_fast_event};
pub(in crate::graphics) use queue::{PresentInbox, enqueue_submit, submit_shared};
pub(in crate::graphics) use render::AuthoredTarget;
pub(crate) use scalar::Decline as RecorderDecline;
pub(in crate::graphics) use scalar::ScalarOperation;
pub(super) use state_objects::{StateObjectOp, invoke_op as invoke_state_object_op};
pub(super) use sync::Issue as QueueIssue;
pub(crate) use worker::Worker;

use std::{collections::BTreeMap, sync::Arc};

const LIST_SHARDS: usize = 64;

#[repr(align(64))]
struct ListShard(std::sync::RwLock<platform::fast_hash::FastHashMap<u64, Arc<RecordedList>>>);

impl Default for ListShard {
    fn default() -> Self {
        Self(std::sync::RwLock::new(
            platform::fast_hash::FastHashMap::default(),
        ))
    }
}

/// 64-way cache-line-padded sharded command-list map so concurrent guest
/// `CallCommands` / `EndRecording` / `AddControlMemory` / `SubmitCommands`
/// threads avoid global RwLock contention.
#[derive(Clone)]
pub(in crate::graphics) struct ListMap(Arc<[ListShard; LIST_SHARDS]>);

impl Default for ListMap {
    fn default() -> Self {
        Self(Arc::new(std::array::from_fn(|_| ListShard::default())))
    }
}

impl ListMap {
    #[inline]
    fn shard(&self, handle: u64) -> &ListShard {
        &self.0[(handle as usize) & (LIST_SHARDS - 1)]
    }

    #[inline]
    fn get(&self, handle: u64) -> Option<Arc<RecordedList>> {
        self.shard(handle).0.read().unwrap().get(&handle).cloned()
    }

    #[inline]
    fn single(&self, call: &Call<'_>) -> Result<Arc<RecordedList>, BootFault> {
        let handle = u64::from_le_bytes(call.read_array::<8>(call.cpu.x[2])?);
        self.get(handle)
            .ok_or_else(|| fault(("invalid NVN command handle", handle)))
    }

    #[inline]
    fn insert(&self, handle: u64, list: Arc<RecordedList>) {
        self.shard(handle).0.write().unwrap().insert(handle, list);
    }

    #[inline]
    fn remove(&self, handle: u64) -> Option<Arc<RecordedList>> {
        self.shard(handle).0.write().unwrap().remove(&handle)
    }
}

#[derive(Default)]
pub(crate) struct Recorders {
    buffers: BTreeMap<u64, Arc<RecorderOwner>>,
    registry_calls: u64,
    registry_waits: u64,
    recording: capture::Counts,
    sealed_handles: u64,
    retired_handles: u64,
    pub(in crate::graphics) lists: ListMap,
    // Handles are published in strictly increasing order under this lock.
    control_owners: BTreeMap<u64, smallvec::SmallVec<[u64; 1]>>,
    next_handle: u64,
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

    pub(in crate::graphics) fn finalize_handle(
        &mut self,
        id: u64,
    ) -> Result<RetiredHandle, BootFault> {
        let list = self
            .lists
            .remove(id)
            .ok_or_else(|| fault(("invalid NVN command handle", id)))?;
        if let Some(control) = list.control {
            let entries = self
                .control_owners
                .get_mut(&control)
                .expect("published control owner");
            let index = entries
                .binary_search(&id)
                .expect("published control handle");
            entries.remove(index);
            if entries.is_empty() {
                self.control_owners.remove(&control);
            }
        }
        self.retired_handles += 1;
        Ok(RetiredHandle { _list: list })
    }
}

pub(in crate::graphics) struct RetiredHandle {
    _list: Arc<RecordedList>,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) recorders: Arc<std::sync::Mutex<Recorders>>,
    queues: BTreeMap<u64, queue::Queue>,
    queue_identities: BTreeMap<u32, u64>,
    next_queue_identity: u32,
    syncs: BTreeMap<u64, sync::SyncPoint>,
    events: BTreeMap<u64, events::Event>,
    pub(in crate::graphics) shared_events: events::SharedEvents,
    pending_issues: Vec<QueueIssue>,
    render: Arc<render::Cache>,
    prep_pool: Arc<prep_pool::PrepPool>,
    wake: Arc<crate::native_threads::Wake>,
    pub(in crate::graphics) present_inbox: queue::PresentInbox,
}

impl State {
    pub(in crate::graphics) fn wake_handle(&self) -> Arc<crate::native_threads::Wake> {
        self.wake.clone()
    }

    fn queue(&self, address: u64) -> Result<&queue::Queue, BootFault> {
        self.queues
            .get(&address)
            .ok_or_else(|| fault(("invalid NVN queue", address)))
    }

    fn queue_mut(&mut self, address: u64) -> Result<&mut queue::Queue, BootFault> {
        self.queues
            .get_mut(&address)
            .ok_or_else(|| fault(("invalid NVN queue", address)))
    }

    fn sync(&self, address: u64) -> Result<&sync::SyncPoint, BootFault> {
        self.syncs
            .get(&address)
            .ok_or_else(|| fault(("invalid NVN sync", address)))
    }

    pub(super) fn flush_open_batch(
        &mut self,
        device: &mut nvn::Device,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        let receipt = device.flush_direct_if_pending().map_err(fault)?;
        self.shared_events.promote_open_signals(receipt.as_ref());
        if let Some(sub) = &receipt {
            for queue in self.queues.values_mut() {
                if !queue.work.is_empty() || queue.tail.is_none() {
                    queue.tail = Some(sub.clone());
                }
            }
        }
        for issue in self.pending_issues.drain(..) {
            let _ = issue.publish(receipt.clone())?;
        }
        Ok(receipt)
    }

    pub(in crate::graphics) fn queue_tail(
        &self,
        address: u64,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        Ok(self.queue(address)?.tail.clone())
    }

    pub(in crate::graphics) fn record_present_copy(
        &mut self,
        address: u64,
        copy: nvn::Submission,
    ) -> Result<(), BootFault> {
        self.queue_mut(address)?.tail = Some(copy);
        Ok(())
    }

    pub(in crate::graphics) fn drain_present_inbox(&mut self) -> Result<(), BootFault> {
        for (address, job, end) in self.present_inbox.take_all() {
            if let Err(err) = self.enqueue_present(address, job, end.clone()) {
                let _ = end.publish(None);
                return Err(err);
            }
        }
        Ok(())
    }

    pub(in crate::graphics) fn enqueue_present(
        &mut self,
        address: u64,
        job: super::native_window::PresentJob,
        end: QueueIssue,
    ) -> Result<(), BootFault> {
        let queue = self.queue_mut(address)?;
        queue.work.push_back(queue::Work::Present { job, end });
        self.wake.notify();
        Ok(())
    }

    pub(in crate::graphics) fn sync_fence(
        &mut self,
        address: u64,
        issue: QueueIssue,
    ) -> Result<(), BootFault> {
        issue.trace_sync("acquire", address, 0);
        self.sync(address)?.fence(issue)
    }

    pub(in crate::graphics) fn defer_queue_issue(
        &mut self,
        call: &mut Call<'_>,
        address: u64,
    ) -> Result<bool, BootFault> {
        if let Some(end) = self.queue(address)?.work.iter().rev().find_map(queue::Work::end) {
            end.defer_issue(call)?;
            return Ok(true);
        }
        Ok(false)
    }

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

fn count(raw: u64, max: usize) -> Result<usize, BootFault> {
    arguments::count(raw, max).map_err(arguments::Invalid::fault)
}

fn add(address: u64, offset: u64) -> Result<u64, BootFault> {
    arguments::add(address, offset).map_err(arguments::Invalid::fault)
}

fn effective_buffer(
    address: u64,
    size: u64,
    uniform: bool,
) -> Result<crate::graphics::guest_shaders::Range, BootFault> {
    arguments::buffer(address, size, uniform).map_err(arguments::Invalid::fault)
}

fn handles_from_map(
    lists: &ListMap,
    call: &Call<'_>,
) -> Result<smallvec::SmallVec<[Arc<RecordedList>; 8]>, BootFault> {
    let n = count(call.cpu.x[1], 65536)?;
    if n == 0 {
        return Ok(smallvec::SmallVec::new());
    }
    if n == 1 {
        let mut out = smallvec::SmallVec::new();
        out.push(lists.single(call)?);
        return Ok(out);
    }
    with_handle_ids_n(call, n, |ids| {
        let mut out = smallvec::SmallVec::with_capacity(ids.len());
        for &handle in ids {
            let list = lists
                .get(handle)
                .ok_or_else(|| fault(("invalid NVN command handle", handle)))?;
            out.push(list);
        }
        Ok(out)
    })
}

fn with_handle_ids_n<T>(
    call: &Call<'_>,
    n: usize,
    f: impl FnOnce(&[u64]) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    if n == 0 {
        return f(&[]);
    }
    let mut stack = [0u64; 32];
    if n <= stack.len() {
        let mut raw = [0u8; 32 * 8];
        call.read_into(call.cpu.x[2], &mut raw[..n * 8])?;
        for (dst, chunk) in stack[..n].iter_mut().zip(raw[..n * 8].chunks_exact(8)) {
            *dst = u64::from_le_bytes(chunk.try_into().unwrap());
        }
        return f(&stack[..n]);
    }
    let raw = call.read(call.cpu.x[2], n * 8)?;
    let heap: Vec<u64> = raw
        .chunks_exact(8)
        .map(|chunk| u64::from_le_bytes(chunk.try_into().unwrap()))
        .collect();
    f(&heap)
}
