//! Guest command-buffer and queue lifetimes. Finished handles own native work;
//! the queue never walks guest draw/state commands.
mod arguments {
    //! Integer argument qualification shared by ordinary and retained SDK routes.
    use super::{BootFault, fault};
    use crate::graphics::guest_shaders::Range;

    #[derive(Clone, Copy)]
    pub(super) enum Invalid {
        Count(u64, usize),
        Overflow,
        UniformSize,
        BufferSlot,
        DescriptorSlot,
        VertexSlot,
        PatchSize,
    }

    impl Invalid {
        pub(super) fn fault(self) -> BootFault {
            match self {
                Self::Count(raw, max) => fault(("invalid NVN entry count", raw, max)),
                Self::Overflow => fault("NVN address overflow"),
                Self::UniformSize => fault("NVN uniform buffer exceeds the 64 KiB limit"),
                Self::BufferSlot => fault("invalid NVN buffer slot"),
                Self::DescriptorSlot => fault("invalid NVN descriptor slot"),
                Self::VertexSlot => fault("invalid NVN vertex buffer slot"),
                Self::PatchSize => fault("NVN tessellation patch must contain vertices"),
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
mod bindings;
mod buffer;
mod clear;
mod compute;
mod context_inputs {
    //! Inherited operands qualifying native variants of draw-free lists.
    use super::{
        bindings::{ComputeNeeds, Registers},
        graphics::Graphics,
        list::Context,
        texture_copy::Strides,
    };
    use std::sync::Arc;

    #[derive(Default)]
    pub(super) struct Inputs {
        clear: ClearNeeds,
        compute: ComputeNeeds,
        rows: bool,
        images: bool,
    }

    impl Inputs {
        pub fn note_strides(&mut self, local: Strides) {
            self.rows |= local.row.is_none();
            self.images |= local.image.is_none();
        }

        pub fn note_clear(&mut self, local: &Graphics) {
            self.clear.0 |= ClearNeeds::ALL.without(local).0;
        }

        pub fn note_compute(&mut self, local: &Registers) {
            self.compute.note(&local.patch);
        }

        pub fn include(&mut self, child: &Self, prefix: &Context) {
            self.clear.0 |= child.clear.without(&prefix.graphics).0;
            self.compute
                .include(&child.compute, &prefix.registers.patch);
            self.rows |= child.rows && prefix.strides.row.is_none();
            self.images |= child.images && prefix.strides.image.is_none();
        }

        pub fn equal(&self, a: &Context, b: &Context) -> bool {
            (!self.rows || a.strides.row == b.strides.row)
                && (!self.images || a.strides.image == b.strides.image)
                && (Arc::ptr_eq(&a.graphics, &b.graphics)
                    || self.clear.equal(&a.graphics, &b.graphics))
                && (Arc::ptr_eq(&a.registers, &b.registers)
                    || self.compute.equal(&a.registers, &b.registers))
        }
    }

    #[derive(Default, Clone, Copy)]
    struct ClearNeeds(u8);

    impl ClearNeeds {
        const SCISSOR: u8 = 1;
        const RENDER: u8 = 2;
        const TARGETS: u8 = 4;
        const ALL: Self = Self(Self::SCISSOR | Self::RENDER | Self::TARGETS);

        fn without(self, local: &Graphics) -> Self {
            let overwritten = u8::from(local.scissor.is_some()) * Self::SCISSOR
                | u8::from(local.render_mode.is_some()) * Self::RENDER
                | u8::from(local.targets.is_some()) * Self::TARGETS;
            Self(self.0 & !overwritten)
        }

        fn equal(self, a: &Graphics, b: &Graphics) -> bool {
            let target = |state: &Graphics| state.targets.as_ref().map(Arc::as_ptr);
            (self.0 & Self::SCISSOR == 0 || a.scissor == b.scissor)
                && (self.0 & Self::RENDER == 0 || a.render_mode == b.render_mode)
                && (self.0 & Self::TARGETS == 0 || target(a) == target(b))
        }
    }
}
mod counter {
    //! NVN timestamp selectors are GPU execution markers in the guest counter
    //! domain. Timestamp resets do not reset or sample the device clock.
    use super::{BootFault, Call, fault};
    use nvn::{Device, Recording};

    pub(super) enum Counter {
        Samples(Option<u64>),
        ResetTimestamp,
        Timestamp { address: u64, top: bool },
    }

    impl Counter {
        pub fn command_bytes(&self) -> u64 {
            match self {
                Self::ResetTimestamp | Self::Samples(None) => 16,
                Self::Timestamp { .. } | Self::Samples(Some(_)) => 24,
            }
        }

        pub fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
            let [_, selector, address, ..] = call.cpu.x;
            let selector = selector as u32;
            Ok(Some(match name {
                "nvnCommandBufferResetCounter" => match selector {
                    0 | 16 => Self::ResetTimestamp,
                    1 => Self::Samples(None),
                    _ => {
                        return Err(fault((
                            "NVN graphics counter reset is not qualified",
                            selector,
                        )));
                    }
                },
                "nvnCommandBufferReportCounter" => {
                    if !matches!(selector, 0 | 1 | 16) {
                        return Err(fault((
                            "NVN graphics counter report is not qualified",
                            selector,
                        )));
                    }
                    if address % 16 != 0 {
                        return Err(fault(("unaligned NVN timestamp report", address)));
                    }
                    if selector == 1 {
                        Self::Samples(Some(address))
                    } else {
                        Self::Timestamp {
                            address,
                            top: selector == 16,
                        }
                    }
                }
                _ => return Ok(None),
            }))
        }

        pub fn record(
            self,
            device: &Device,
            list: &mut Option<Recording>,
        ) -> Result<(), BootFault> {
            if matches!(self, Self::Samples(_)) {
                return Err(fault("sample counter requires logical queue"));
            }
            if let Self::Timestamp { address, top } = self {
                let target = device.binding(address, 16).map_err(fault)?;
                let list = list.get_or_insert_with(|| device.begin_recording());
                device
                    .record(list, |recorder| recorder.report_timestamp(&target, top))
                    .map_err(fault)?;
            }
            Ok(())
        }
    }
}
mod draw_args;
mod events;
mod graphics;
mod list;
mod predicate;
mod queue;
mod raster;
mod render;
pub(in crate::graphics) use render::AuthoredTarget;
mod requirements;
mod schedule;
pub(in crate::graphics) use schedule::PoolIssue;
mod state_objects;
mod sync;
pub(super) use sync::Issue as QueueIssue;
mod texture_clear;
mod texture_copy;
mod transfer {
    //! Transfer operands become native list inputs, not guest pointers to reread.
    use super::{BootFault, Call, add, fault};

    pub(super) enum Transfer {
        Copy {
            source: u64,
            destination: u64,
            size: u64,
        },
        Fill {
            destination: u64,
            size: u64,
            word: u32,
        },
        Upload {
            destination: u64,
            bytes: Vec<u8>,
        },
    }

    impl Transfer {
        pub(super) fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
            let x = call.cpu.x;
            Ok(Some(match name {
                "nvnCommandBufferCopyBufferToBuffer" => Self::Copy {
                    source: x[1],
                    destination: x[2],
                    size: x[3],
                },
                "nvnCommandBufferClearBuffer" => Self::Fill {
                    destination: x[1],
                    size: x[2],
                    word: x[3] as u32,
                },
                "nvnCommandBufferReportValue" => Self::Fill {
                    destination: x[2],
                    size: 4,
                    word: x[1] as u32,
                },
                "nvnCommandBufferUpdateUniformBuffer" => {
                    if x[4] > (16 << 20) || add(x[3], x[4])? > x[2] {
                        return Err(fault("invalid uniform buffer update range"));
                    }
                    Self::Upload {
                        destination: add(x[1], x[3])?,
                        bytes: if x[4] == 0 {
                            Vec::new()
                        } else {
                            call.read(x[5], x[4] as usize)?
                        },
                    }
                }
                _ => return Ok(None),
            }))
        }

        pub(super) fn decode_deferred(
            call: &Call<'_>,
            name: &str,
        ) -> Result<Option<Self>, BootFault> {
            let x = call.cpu.x;
            Ok(Some(match name {
                "nvnCommandBufferClearBuffer" => {
                    if x[1] % 4 != 0 || x[2] % 4 != 0 {
                        return Err(fault(nvn::Error::Invalid("unaligned clear")));
                    }
                    Self::Fill {
                        destination: x[1],
                        size: x[2],
                        word: x[3] as u32,
                    }
                }
                "nvnCommandBufferReportValue" => {
                    if x[2] % 4 != 0 {
                        return Err(fault(nvn::Error::Invalid("unaligned clear")));
                    }
                    Self::Fill {
                        destination: x[2],
                        size: 4,
                        word: x[1] as u32,
                    }
                }
                "nvnCommandBufferUpdateUniformBuffer" => {
                    if x[4] > (16 << 20) || add(x[3], x[4])? > x[2] {
                        return Err(fault("invalid uniform buffer update range"));
                    }
                    Self::Upload {
                        destination: add(x[1], x[3])?,
                        bytes: if x[4] == 0 {
                            Vec::new()
                        } else {
                            call.read(x[5], x[4] as usize)?
                        },
                    }
                }
                _ => return Ok(None),
            }))
        }

        pub(super) fn encode_prepared(
            &self,
            device: &crate::graphics::native_backend::Preparation,
            recording: &mut nvn::Recording,
        ) -> Result<(), BootFault> {
            match self {
                &Self::Fill {
                    destination,
                    size,
                    word,
                } => {
                    if size == 0 {
                        return Ok(());
                    }
                    let mut missing = Vec::new();
                    let coverage = device
                        .binding_coverage(destination, size, &mut missing)
                        .map_err(fault)?;
                    if !missing.is_empty() {
                        return Err(fault(nvn::Error::Address(destination)));
                    }
                    device
                        .record(recording, |recorder| {
                            for (_, slice) in coverage.slices() {
                                recorder.clear_physical(slice, word)?;
                            }
                            Ok(())
                        })
                        .map_err(fault)
                }
                Self::Upload { destination, bytes } => {
                    if bytes.is_empty() {
                        return Ok(());
                    }
                    let mut missing = Vec::new();
                    let coverage = device
                        .binding_coverage(*destination, bytes.len() as u64, &mut missing)
                        .map_err(fault)?;
                    if !missing.is_empty() {
                        return Err(fault(nvn::Error::Address(*destination)));
                    }
                    device
                        .record(recording, |recorder| {
                            for (guest, slice) in coverage.slices() {
                                let off = (*guest - *destination) as usize;
                                let len = slice.size() as usize;
                                recorder.upload_physical(slice, &bytes[off..off + len])?;
                            }
                            Ok(())
                        })
                        .map_err(fault)
                }
                Self::Copy { .. } => unreachable!("buffer copy uses live native map"),
            }
        }

        pub(super) fn encode(&self, recorder: &mut nvn::Recorder<'_>) -> Result<(), nvn::Error> {
            match self {
                &Self::Copy {
                    source,
                    destination,
                    size,
                } => recorder.copy_buffer(source, destination, size),
                &Self::Fill {
                    destination,
                    size,
                    word,
                } => recorder.clear_buffer(destination, size, word),
                Self::Upload { destination, bytes } => recorder.upload(*destination, bytes),
            }
        }
    }
}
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
    record_event, record_native, retain_recorder,
};
pub(in crate::graphics) use events::{SharedEvents, try_fast_event};
use list::List;
pub(super) async fn yield_realizer() {
    list::yield_owner().await;
}
pub(in crate::graphics) use queue::PresentInbox;
pub(super) use queue::{Accepted, Admission, Cancellation, PreparationActor, Prepared};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
pub(crate) use worker::Worker;

const LIST_SHARDS: usize = 64;

#[repr(align(64))]
struct ListShard(std::sync::RwLock<platform::fast_hash::FastHashMap<u64, Arc<List>>>);

impl Default for ListShard {
    fn default() -> Self {
        Self(std::sync::RwLock::new(
            platform::fast_hash::FastHashMap::default(),
        ))
    }
}

/// 64-way cache-line-padded sharded command-list map so concurrent guest
/// `CallCommands` / `EndRecording` / `AddControlMemory` threads avoid global
/// RwLock contention.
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
    fn get(&self, handle: u64) -> Option<Arc<List>> {
        self.shard(handle).0.read().unwrap().get(&handle).cloned()
    }

    #[inline]
    fn contains(&self, handle: u64) -> bool {
        self.shard(handle).0.read().unwrap().contains_key(&handle)
    }

    #[inline]
    fn insert(&self, handle: u64, list: Arc<List>) {
        self.shard(handle).0.write().unwrap().insert(handle, list);
    }

    #[inline]
    fn remove(&self, handle: u64) -> Option<Arc<List>> {
        self.shard(handle).0.write().unwrap().remove(&handle)
    }

    fn len(&self) -> usize {
        self.0.iter().map(|s| s.0.read().unwrap().len()).sum()
    }
}

#[derive(Default)]
pub(crate) struct Recorders {
    buffers: BTreeMap<u64, Arc<RecorderOwner>>,
    registry_calls: u64,
    registry_waits: u64,
    recording: buffer::Counts,
    sealed_handles: u64,
    retired_handles: u64,
    pub(in crate::graphics) lists: ListMap,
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
    pub(in crate::graphics) shared_events: events::SharedEvents,
    event_demands: schedule::EventDemands,
    batch: schedule::Ready,
    render: render::Cache,
    render_demand: render::Demand,
    recording_pool: Option<Arc<nvn::RecordingPool>>,
    pending: BTreeSet<u64>,
    wake: Arc<crate::native_threads::Wake>,
    pub(in crate::graphics) present_inbox: queue::PresentInbox,
}

#[derive(Clone)]
enum Point {
    // These commands apply at a specific queue position, not at record time.
    Fence(sync::SyncPoint),
    Wait(sync::SyncPoint),
    Engine(u8),
    Event(events::Action),
    Scene(Arc<super::native_scene::Marker>),
    Conditional {
        test: predicate::Condition,
        programs: usize,
        points: usize,
        scene_window_reference: bool,
        input_plan: Option<super::guest_memory::IssuePlan>,
    },
    ConditionalBatch {
        gates: Arc<[(std::ops::Range<usize>, predicate::Condition)]>,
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

pub(super) use state_objects::{StateObjectOp, invoke_op as invoke_state_object_op};

pub(super) use buffer::{LocalOp, record_local};
pub(in crate::graphics) use buffer::{initialize_native_shared, offload_drop};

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
            .remove(id)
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
    with_handle_ids(call, |ids| {
        for &handle in ids {
            if !state.lists.contains(handle) {
                return Err(fault(("invalid NVN command handle", handle)));
            }
        }
        Ok(())
    })
}

fn handles_from_map(
    lists: &ListMap,
    call: &Call<'_>,
) -> Result<smallvec::SmallVec<[Arc<List>; 8]>, BootFault> {
    let n = count(call.cpu.x[1], 65536)?;
    if n == 0 {
        return Ok(smallvec::SmallVec::new());
    }
    if n == 1 {
        let handle = u64::from_le_bytes(call.read_array::<8>(call.cpu.x[2])?);
        let list = lists
            .get(handle)
            .ok_or_else(|| fault(("invalid NVN command handle", handle)))?;
        let mut out = smallvec::SmallVec::new();
        out.push(list);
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

fn with_handle_ids<T>(
    call: &Call<'_>,
    body: impl FnOnce(&[u64]) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let n = count(call.cpu.x[1], 65536)?;
    if n == 0 {
        return body(&[]);
    }
    if n == 1 {
        let single = [u64::from_le_bytes(call.read_array::<8>(call.cpu.x[2])?)];
        return body(&single);
    }
    with_handle_ids_n(call, n, body)
}

fn with_handle_ids_n<T>(
    call: &Call<'_>,
    n: usize,
    body: impl FnOnce(&[u64]) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let mut stack = [0u64; 8];
    let heap;
    let ids: &[u64] = if n <= stack.len() {
        let mut raw = [0u8; 64];
        call.read_into(call.cpu.x[2], &mut raw[..n * 8])?;
        for (slot, chunk) in stack[..n].iter_mut().zip(raw[..n * 8].chunks_exact(8)) {
            *slot = u64::from_le_bytes(chunk.try_into().unwrap());
        }
        &stack[..n]
    } else {
        let raw = call.read(call.cpu.x[2], n * 8)?;
        heap = raw
            .chunks_exact(8)
            .map(|bytes| u64::from_le_bytes(bytes.try_into().unwrap()))
            .collect::<Vec<_>>();
        &heap
    };
    body(ids)
}

fn add(address: u64, offset: u64) -> Result<u64, BootFault> {
    arguments::add(address, offset).map_err(arguments::Invalid::fault)
}
