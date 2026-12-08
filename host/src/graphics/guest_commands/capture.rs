//! Flat POD command capture into `Draft` -> `RecordedList`.
//! Recording touches only the per-buffer `Recorder` lock and read-mostly
//! resource mirrors (`ListMap`, `DescriptorObjects`, `SharedPrograms`, `TextureObjects`).
use super::{
    BootFault, Call, GuestDevice, ListMap, Recorders, ScalarOperation, add,
    clear::Clear,
    count,
    draw_args::Draw,
    effective_buffer,
    events::{self, Action as EventAction},
    fault,
    graphics::{Condition, RenderMode, Stream},
    sync::SyncPoint,
    texture_copy::Transfer as TextureCopy,
};
use crate::graphics::{
    guest_memory::{DescriptorPool, TextureBinding, TextureObjects, lookup_descriptor_pool},
    guest_shaders::{self, Program, Range},
    native_backend::DeviceRef,
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const COMMAND_MIN: u64 = 512;
const CONTROL_MIN: u64 = 256;
const CONTROL_RECORDING: u64 = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::graphics::guest_commands) enum DeferredKind {
    Texture,
    Sampler,
    Image,
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) enum Cmd {
    Engine(u8),
    Barrier(nvn::Barrier),
    CounterSamplesReset,
    CounterSamplesReport(u64),
    CounterTimestamp {
        address: u64,
        top: bool,
    },
    ClearBuffer {
        dst: u64,
        size: u64,
        word: u32,
    },
    CopyBuffer {
        src: u64,
        dst: u64,
        size: u64,
    },
    UploadUniform {
        dst: u64,
        bytes_off: u32,
        len: u32,
    },
    Clear(u32),
    TextureCopy(u32),
    CopyRowStride(u64),
    CopyImageStride(u64),
    SetTexturePool(u32),
    SetSamplerPool(u32),
    BindProgram {
        mask: u8,
        program_idx: u32,
    },
    BindBuffers {
        stage: u8,
        uniform: bool,
        first: u8,
        count: u8,
        range_idx: u32,
    },
    BindUniform1 {
        stage: u8,
        slot: u8,
        range: Range,
    },
    BindStorage1 {
        stage: u8,
        slot: u8,
        range: Range,
    },
    BindHandles {
        stage: u8,
        kind: DeferredKind,
        first: u8,
        count: u8,
        handle_idx: u32,
    },
    BindHandle1 {
        stage: u8,
        kind: DeferredKind,
        slot: u8,
        handle: u64,
    },
    BindHandlesDeferred {
        stage: u8,
        kind: DeferredKind,
        first: u8,
        count: u8,
        addr: u64,
    },
    PushConstants {
        stages_mask: u8,
        bank: u8,
        first_word: u8,
        word_count: u8,
        bytes_off: u32,
    },
    SetTargets {
        color_start: u32,
        color_count: u8,
        depth_idx: u32,
    },
    SetRateImage(u32),
    BindBlendState(u64),
    BindDepthStencilState(u64),
    BindColorState(u32),
    BindChannelMaskState(u32),
    BindPolygonState(u32),
    BindMultisampleAlphaToCoverage(bool),
    BindVertexBuffers {
        first: u8,
        count: u8,
        range_idx: u32,
    },
    BindVertexBuffer1 {
        slot: u8,
        range: Range,
    },
    BindVertexAttribState(u32),
    BindVertexStreamState(u32),
    SetViewport([f32; 4]),
    SetScissor([i32; 4]),
    SetDepthRange([f32; 2]),
    SetDepthBounds(Option<[u32; 2]>),
    SetRenderMode(RenderMode),
    SetPalette {
        index: u8,
        word: u64,
    },
    SetBlendColor([f32; 4]),
    SetAlphaRef(f32),
    SetLineWidth(f32),
    SetPointSize(f32),
    SetDepthBias([f32; 3]),
    SetStencil {
        field: u8,
        faces: u8,
        val: Option<u32>,
    },
    SetRasterDiscard(bool),
    SetDepthClamp(bool),
    SetRateViewport(bool),
    SetRestart(Option<u32>),
    SetGeometryMode(u32),
    SetSampleMask(u32),
    SetPatchSize(u32),
    Draw(Draw),
    Dispatch([u32; 3]),
    DispatchIndirect(u64),
    FenceSync(u32),
    WaitSync(u32),
    EventWait(u32),
    EventSignal(u32),
    CallList(u32),
}

pub(in crate::graphics) struct RecordedList {
    pub id: u64,
    pub device: DeviceRef,
    pub control: Option<u64>,
    pub command_bytes: u64,
    pub cmds: Box<[Cmd]>,
    pub bytes: Box<[u8]>,
    pub ranges: Box<[Range]>,
    pub handles: Box<[u64]>,
    pub opt_textures: Box<[Option<TextureBinding>]>,
    pub programs: Box<[Option<Arc<Program>>]>,
    pub pools: Box<[DescriptorPool]>,
    pub clears: Box<[Clear]>,
    pub tex_copies: Box<[Box<TextureCopy>]>,
    pub syncs: Box<[SyncPoint]>,
    pub events: Box<[EventAction]>,
    pub lists: Box<[Arc<RecordedList>]>,
    pub deferred_addrs: Box<[u64]>,
    pub first_sample_op: u8,
}

#[derive(Default)]
pub(super) struct Draft {
    pub(super) cmds: Vec<Cmd>,
    bytes: Vec<u8>,
    ranges: Vec<Range>,
    handles: Vec<u64>,
    opt_textures: Vec<Option<TextureBinding>>,
    programs: Vec<Option<Arc<Program>>>,
    pools: Vec<DescriptorPool>,
    clears: Vec<Clear>,
    tex_copies: Vec<Box<TextureCopy>>,
    syncs: Vec<SyncPoint>,
    events: Vec<EventAction>,
    lists: Vec<Arc<RecordedList>>,
    deferred_addrs: BTreeSet<u64>,
    pub(super) command_bytes: u64,
}

impl Draft {
    fn new(engine: u8) -> Self {
        let mut draft = Self::default();
        draft.cmds.reserve(64);
        draft.cmds.push(Cmd::Engine(engine));
        draft
    }

    fn push_bytes(&mut self, slice: &[u8]) -> u32 {
        let off = self.bytes.len() as u32;
        self.bytes.extend_from_slice(slice);
        off
    }

    fn finish(self, id: u64, device: DeviceRef, control: Option<u64>) -> RecordedList {
        let mut first_sample_op = 0u8;
        for cmd in &self.cmds {
            match *cmd {
                Cmd::CounterSamplesReset => {
                    first_sample_op = 1;
                    break;
                }
                Cmd::CounterSamplesReport(_) => {
                    first_sample_op = 2;
                    break;
                }
                Cmd::CallList(idx) => {
                    let sub = self.lists[idx as usize].first_sample_op;
                    if sub != 0 {
                        first_sample_op = sub;
                        break;
                    }
                }
                _ => {}
            }
        }
        RecordedList {
            id,
            device,
            control,
            command_bytes: self.command_bytes,
            cmds: self.cmds.into_boxed_slice(),
            bytes: self.bytes.into_boxed_slice(),
            ranges: self.ranges.into_boxed_slice(),
            handles: self.handles.into_boxed_slice(),
            opt_textures: self.opt_textures.into_boxed_slice(),
            programs: self.programs.into_boxed_slice(),
            pools: self.pools.into_boxed_slice(),
            clears: self.clears.into_boxed_slice(),
            tex_copies: self.tex_copies.into_boxed_slice(),
            syncs: self.syncs.into_boxed_slice(),
            events: self.events.into_boxed_slice(),
            lists: self.lists.into_boxed_slice(),
            deferred_addrs: self.deferred_addrs.into_iter().collect(),
            first_sample_op,
        }
    }
}

pub(in crate::graphics) struct RecorderOwner {
    state: Mutex<Recorder>,
    registered: AtomicBool,
}

impl RecorderOwner {
    pub(super) fn new(device: DeviceRef) -> Self {
        Self {
            state: Mutex::new(Recorder::new(device)),
            registered: AtomicBool::new(true),
        }
    }

    pub(in crate::graphics) fn state(&self) -> &Mutex<Recorder> {
        &self.state
    }

    pub(super) fn registered(&self) -> bool {
        self.registered.load(Ordering::Acquire)
    }

    pub(super) fn retire(&self) {
        self.registered.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Counts {
    local_calls: u64,
    local_waits: u64,
    native_calls: u64,
    native_waits: u64,
    selection_hits: u64,
    selection_misses: u64,
    clear_launches: u64,
    dispatch_launches: u64,
    draw_launches: u64,
}

impl Counts {
    fn note_selection(&mut self, hit: bool) {
        self.selection_hits = self.selection_hits.saturating_add(u64::from(hit));
        self.selection_misses = self.selection_misses.saturating_add(u64::from(!hit));
    }

    pub(super) fn include(&mut self, other: Self) {
        self.local_calls += other.local_calls;
        self.local_waits += other.local_waits;
        self.native_calls += other.native_calls;
        self.native_waits += other.native_waits;
        self.selection_hits += other.selection_hits;
        self.selection_misses += other.selection_misses;
        self.clear_launches += other.clear_launches;
        self.dispatch_launches += other.dispatch_launches;
        self.draw_launches += other.draw_launches;
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "local_calls={} local_waits={} native_buffer_calls={} native_buffer_waits={} selection_hits={} selection_misses={} clear_launches={} dispatch_launches={} draw_launches={}",
            self.local_calls,
            self.local_waits,
            self.native_calls,
            self.native_waits,
            self.selection_hits,
            self.selection_misses,
            self.clear_launches,
            self.dispatch_launches,
            self.draw_launches,
        )
    }
}

pub(crate) struct Recorder {
    pub(super) buffer: Option<Buffer>,
    pub(super) counts: Counts,
}

impl Recorder {
    fn new(device: DeviceRef) -> Self {
        Self {
            buffer: Some(Buffer::new(device)),
            counts: Counts::default(),
        }
    }

    fn buffer(&mut self, address: u64) -> Result<&mut Buffer, BootFault> {
        self.buffer
            .as_mut()
            .ok_or_else(|| fault(("retired NVN command buffer", address)))
    }

    pub(in crate::graphics) fn note_local(&mut self, waited: bool, selected: bool) {
        self.counts.local_calls = self.counts.local_calls.saturating_add(1);
        self.counts.local_waits = self.counts.local_waits.saturating_add(u64::from(waited));
        self.counts.note_selection(selected);
    }

    pub(in crate::graphics) fn note_native(&mut self, waited: bool, selected: bool) {
        self.counts.native_calls += 1;
        self.counts.native_waits += u64::from(waited);
        self.counts.note_selection(selected);
    }
}

pub(super) struct Buffer {
    device: DeviceRef,
    engine: u8,
    callback: u64,
    callback_data: u64,
    command_callback: bool,
    control_callback: bool,
    command_size: u64,
    command_capacity: Option<u64>,
    pub(super) command_used: u64,
    control_base: u64,
    control_size: u64,
    control_used: u64,
    pub(super) open: Option<Draft>,
}

impl Buffer {
    fn new(device: DeviceRef) -> Self {
        Self {
            device,
            engine: 0,
            callback: 0,
            callback_data: 0,
            command_callback: true,
            control_callback: true,
            command_size: 0,
            command_capacity: None,
            command_used: 0,
            control_base: 0,
            control_size: 0,
            control_used: 0,
            open: None,
        }
    }

    fn draft(&mut self) -> Result<&mut Draft, BootFault> {
        self.open
            .as_mut()
            .ok_or_else(|| fault("NVN command buffer is not recording"))
    }

    fn command_free(&self) -> u64 {
        let limit = self
            .command_capacity
            .unwrap_or(self.command_size)
            .min(self.command_size);
        limit.saturating_sub(self.command_used)
    }

    pub(super) fn can_charge(&self, bytes: u64) -> bool {
        self.command_used.checked_add(bytes).is_some_and(|used| {
            used <= self
                .command_size
                .min(self.command_capacity.unwrap_or(self.command_size))
        })
    }

    pub(super) fn charge(&mut self, bytes: u64) -> Result<(), BootFault> {
        self.command_used = add(self.command_used, bytes)?;
        let draft = self.draft()?;
        draft.command_bytes = add(draft.command_bytes, bytes)?;
        Ok(())
    }

    pub(super) fn push_cmd(&mut self, cmd: Cmd) -> Result<(), BootFault> {
        self.draft()?.cmds.push(cmd);
        Ok(())
    }

    pub(super) fn refill_command(&self, call: &mut Call<'_>, bytes: u64) -> Result<(), BootFault> {
        if !self.command_callback || self.callback == 0 {
            return Err(fault((
                "NVN command pool exhausted",
                bytes,
                self.command_free(),
            )));
        }
        let mut args = self.callback_args(call.cpu.x[0], false);
        args[2] = COMMAND_MIN.max(bytes);
        call.defer_retry(self.callback, args)
    }

    fn callback_args(&self, address: u64, control: bool) -> Vec<u64> {
        vec![
            address,
            u64::from(control),
            if control { CONTROL_MIN } else { COMMAND_MIN },
            self.callback_data,
        ]
    }
}

struct Current {
    book: Weak<Mutex<Recorders>>,
    address: u64,
    recorder: Weak<RecorderOwner>,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

pub(in crate::graphics) fn cached_recorder(
    book: &Arc<Mutex<Recorders>>,
    address: u64,
) -> Option<Arc<RecorderOwner>> {
    CURRENT.with(|current| {
        let current = current.borrow();
        let current = current.as_ref()?;
        if current.address != address || current.book.as_ptr() != Arc::as_ptr(book) {
            return None;
        }
        let recorder = current.recorder.upgrade()?;
        recorder.registered().then_some(recorder)
    })
}

pub(in crate::graphics) fn retain_recorder(
    book: &Arc<Mutex<Recorders>>,
    address: u64,
    recorder: &Arc<RecorderOwner>,
) {
    CURRENT.with(|current| {
        *current.borrow_mut() = Some(Current {
            book: Arc::downgrade(book),
            address,
            recorder: Arc::downgrade(recorder),
        });
    });
}

pub(in crate::graphics) fn initialize_native_shared(
    owner: DeviceRef,
    state: &mut Recorders,
    call: &mut Call<'_>,
    waited: bool,
) -> Result<(), BootFault> {
    state.note_registry(waited);
    let x = call.cpu.x;
    let address = x[0];
    if state.buffers.contains_key(&address) {
        return Err(fault(("NVN command buffer already initialized", address)));
    }
    let mut bytes = [0; 0xa0];
    bytes[..4].copy_from_slice(b"CMDB");
    bytes[0x20..0x28].copy_from_slice(&u64::MAX.to_le_bytes());
    bytes[0x40..0x48].copy_from_slice(&x[1].to_le_bytes());
    call.write(address, &bytes)?;
    state
        .buffers
        .insert(address, Arc::new(RecorderOwner::new(owner)));
    call.cpu.x[0] = 1;
    Ok(())
}

pub(in crate::graphics) fn offload_drop<T: Send + 'static>(retired: T) {
    static TX: OnceLock<mpsc::SyncSender<Box<dyn FnOnce() + Send>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Box<dyn FnOnce() + Send>>(256);
        let _ = std::thread::Builder::new()
            .name("nvn-drop".into())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    job();
                }
            });
        tx
    });
    let mut boxed: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(move || drop(retired)));
    if let Err(mpsc::TrySendError::Full(job) | mpsc::TrySendError::Disconnected(job)) =
        tx.try_send(boxed.take().unwrap())
    {
        job();
    }
}

pub(in crate::graphics) enum RecorderResources {
    TexturePool(DescriptorPool),
    SamplerPool(DescriptorPool),
    Program {
        mask: u8,
        program: Option<Arc<Program>>,
    },
    CommandMemory {
        size: u64,
        capacity: Result<Option<u64>, BootFault>,
    },
    Scratch(Result<(), BootFault>),
    Error(BootFault),
}

impl RecorderResources {
    pub(in crate::graphics) const fn owns(name: &str) -> bool {
        matches!(
            name.as_bytes(),
            b"nvnCommandBufferBindProgram"
                | b"nvnCommandBufferSetTexturePool"
                | b"nvnCommandBufferSetSamplerPool"
                | b"nvnCommandBufferAddCommandMemory"
                | b"nvnCommandBufferSetShaderScratchMemory"
        )
    }

    pub(in crate::graphics) fn capture_shared(
        buffers: &crate::graphics::guest_memory::BufferObjects,
        programs: &guest_shaders::SharedPrograms,
        descriptors: &crate::graphics::guest_memory::DescriptorObjects,
        x: &[u64],
        name: &str,
    ) -> Self {
        match name {
            "nvnCommandBufferAddCommandMemory" => {
                let capacity = if x[1] == 0 {
                    Ok(None)
                } else if !x[2].is_multiple_of(4) {
                    Err(fault(("unaligned NVN command memory offset", x[2])))
                } else {
                    let checked = if x[3] == COMMAND_MIN { 1 } else { x[3] };
                    buffers
                        .pool_remaining(x[1], x[2], checked)
                        .map(|rem| Some(rem.min(x[3])))
                };
                Self::CommandMemory {
                    size: x[3],
                    capacity,
                }
            }
            "nvnCommandBufferSetShaderScratchMemory" => Self::Scratch(if x[1] != 0 {
                buffers.pool_range(x[1], x[2], x[3]).map(|_| ())
            } else if x[2] != 0 || x[3] != 0 {
                Err(fault("NVN shader scratch range has no memory pool"))
            } else {
                Ok(())
            }),
            "nvnCommandBufferSetTexturePool" => {
                match lookup_descriptor_pool(descriptors, x[1], false) {
                    Ok(p) => Self::TexturePool(p),
                    Err(e) => Self::Error(e),
                }
            }
            "nvnCommandBufferSetSamplerPool" => {
                match lookup_descriptor_pool(descriptors, x[1], true) {
                    Ok(p) => Self::SamplerPool(p),
                    Err(e) => Self::Error(e),
                }
            }
            "nvnCommandBufferBindProgram" => {
                if x[2] & !255 != 0 {
                    return Self::Error(fault(("invalid NVN program stage mask", x[2])));
                }
                if x[1] == 0 {
                    Self::Program {
                        mask: x[2] as u8,
                        program: None,
                    }
                } else {
                    match guest_shaders::lookup_program(programs, x[1]) {
                        Ok(program) => Self::Program {
                            mask: x[2] as u8,
                            program: Some(program),
                        },
                        Err(e) => Self::Error(e),
                    }
                }
            }
            _ => unreachable!("RecorderResources::owns"),
        }
    }

    pub(in crate::graphics) fn record(
        self,
        recorder: &mut Recorder,
        call: &mut Call<'_>,
    ) -> Result<(), BootFault> {
        let buffer = recorder.buffer(call.cpu.x[0])?;
        match self {
            Self::Error(e) => return Err(e),
            Self::CommandMemory { size, capacity } => {
                let capacity = capacity?;
                buffer.command_size = size;
                buffer.command_capacity = capacity;
                buffer.command_used = 0;
            }
            Self::Scratch(range) => {
                buffer.draft()?;
                range?;
                if !buffer.can_charge(24) {
                    return buffer.refill_command(call, 24);
                }
                buffer.charge(24)?;
            }
            Self::TexturePool(pool) => {
                buffer.draft()?;
                if !buffer.can_charge(16) {
                    return buffer.refill_command(call, 16);
                }
                buffer.charge(16)?;
                let draft = buffer.draft()?;
                let idx = draft.pools.len() as u32;
                draft.pools.push(pool);
                draft.cmds.push(Cmd::SetTexturePool(idx));
            }
            Self::SamplerPool(pool) => {
                buffer.draft()?;
                if !buffer.can_charge(16) {
                    return buffer.refill_command(call, 16);
                }
                buffer.charge(16)?;
                let draft = buffer.draft()?;
                let idx = draft.pools.len() as u32;
                draft.pools.push(pool);
                draft.cmds.push(Cmd::SetSamplerPool(idx));
            }
            Self::Program { mask, program } => {
                buffer.draft()?;
                if !buffer.can_charge(16) {
                    return buffer.refill_command(call, 16);
                }
                buffer.charge(16)?;
                let draft = buffer.draft()?;
                let program_idx = match program {
                    Some(program) => {
                        let idx = draft.programs.len() as u32;
                        draft.programs.push(Some(program));
                        idx
                    }
                    None => u32::MAX,
                };
                draft.cmds.push(Cmd::BindProgram { mask, program_idx });
            }
        }
        Ok(())
    }
}

pub(in crate::graphics) struct RecorderEvent(Option<EventAction>);

impl RecorderEvent {
    pub(in crate::graphics) const fn owns(name: &str) -> bool {
        matches!(
            name.as_bytes(),
            b"nvnCommandBufferWaitEvent" | b"nvnCommandBufferSignalEvent"
        )
    }

    pub(in crate::graphics) fn capture_shared(
        events: &events::SharedEvents,
        call: &Call<'_>,
        name: &str,
    ) -> Result<Self, BootFault> {
        EventAction::decode_shared(events, call, name).map(|event| Self(Some(event)))
    }

    pub(in crate::graphics) fn empty() -> Self {
        Self(None)
    }
}

pub(in crate::graphics) fn record_event(
    recorder: &mut Recorder,
    call: &mut Call<'_>,
    event: RecorderEvent,
) -> Result<(), BootFault> {
    let address = call.cpu.x[0];
    let buffer = recorder.buffer(address)?;
    buffer.draft()?;
    let event = event.0.expect("captured recorder event");
    if !buffer.can_charge(24) {
        return buffer.refill_command(call, 24);
    }
    buffer.charge(24)?;
    let draft = buffer.draft()?;
    let idx = draft.events.len() as u32;
    let is_wait = matches!(event, EventAction::Wait { .. });
    draft.events.push(event);
    draft.cmds.push(if is_wait {
        Cmd::EventWait(idx)
    } else {
        Cmd::EventSignal(idx)
    });
    Ok(())
}

impl RecorderOwner {
    pub(in crate::graphics) const fn owns_texture(name: &str) -> bool {
        matches!(
            name.as_bytes(),
            b"nvnCommandBufferSetRenderTargets"
                | b"nvnCommandBufferBindShadingRateImage"
                | b"nvnCommandBufferClearTexture"
                | b"nvnCommandBufferClearTexturei"
                | b"nvnCommandBufferClearTextureui"
                | b"nvnCommandBufferCopyBufferToTexture"
                | b"nvnCommandBufferCopyTextureToBuffer"
                | b"nvnCommandBufferCopyTextureToTexture"
        )
    }

    pub(in crate::graphics) const fn owns_transfer(name: &str) -> bool {
        matches!(
            name.as_bytes(),
            b"nvnCommandBufferUpdateUniformBuffer"
                | b"nvnCommandBufferClearBuffer"
                | b"nvnCommandBufferReportValue"
        )
    }
}

impl Recorder {
    pub(in crate::graphics) fn record_transfer(
        &mut self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<(), BootFault> {
        let address = call.cpu.x[0];
        let buffer = self.buffer(address)?;
        buffer.draft()?;
        let x = call.cpu.x;
        let cmd = match name {
            "nvnCommandBufferClearBuffer" => {
                if x[1] % 4 != 0 || x[2] % 4 != 0 {
                    return Err(fault(nvn::Error::Invalid("unaligned clear")));
                }
                Cmd::ClearBuffer {
                    dst: x[1],
                    size: x[2],
                    word: x[3] as u32,
                }
            }
            "nvnCommandBufferReportValue" => {
                if x[2] % 4 != 0 {
                    return Err(fault(nvn::Error::Invalid("unaligned clear")));
                }
                Cmd::ClearBuffer {
                    dst: x[2],
                    size: 4,
                    word: x[1] as u32,
                }
            }
            "nvnCommandBufferUpdateUniformBuffer" => {
                if x[4] > (16 << 20) || add(x[3], x[4])? > x[2] {
                    return Err(fault("invalid uniform buffer update range"));
                }
                let dst = add(x[1], x[3])?;
                let len = x[4] as u32;
                if !buffer.can_charge(32) {
                    return buffer.refill_command(call, 32);
                }
                buffer.charge(32)?;
                let bytes_off = if len == 0 {
                    0
                } else {
                    let raw = call.read(x[5], len as usize)?;
                    buffer.draft()?.push_bytes(&raw)
                };
                buffer.push_cmd(Cmd::UploadUniform {
                    dst,
                    bytes_off,
                    len,
                })?;
                return Ok(());
            }
            _ => return Err(fault(("unsupported NVN transfer recorder operation", name))),
        };
        if !buffer.can_charge(32) {
            return buffer.refill_command(call, 32);
        }
        buffer.charge(32)?;
        buffer.push_cmd(cmd)?;
        Ok(())
    }

    pub(in crate::graphics) fn record_texture(
        &mut self,
        textures: &TextureObjects,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<(), BootFault> {
        let address = call.cpu.x[0];
        let buffer = self.buffer(address)?;
        buffer.draft()?;
        if let Some(copy) = TextureCopy::decode(textures, call, name)? {
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            let draft = buffer.draft()?;
            let idx = draft.tex_copies.len() as u32;
            draft.tex_copies.push(Box::new(copy));
            draft.cmds.push(Cmd::TextureCopy(idx));
            return Ok(());
        }
        if !buffer.can_charge(16) {
            return buffer.refill_command(call, 16);
        }
        let x = call.cpu.x;
        match name {
            "nvnCommandBufferSetRenderTargets" => {
                let count = count(x[1], 8)?;
                let mut addrs = [0u64; 8];
                let mut views = [0u64; 8];
                if count != 0 {
                    if x[2] != 0 {
                        let mut raw = [0u8; 64];
                        call.read_into(x[2], &mut raw[..count * 8])?;
                        for (dst, chunk) in addrs[..count]
                            .iter_mut()
                            .zip(raw[..count * 8].chunks_exact(8))
                        {
                            *dst = u64::from_le_bytes(chunk.try_into().unwrap());
                        }
                    }
                    if x[3] != 0 {
                        let mut raw = [0u8; 64];
                        call.read_into(x[3], &mut raw[..count * 8])?;
                        for (dst, chunk) in views[..count]
                            .iter_mut()
                            .zip(raw[..count * 8].chunks_exact(8))
                        {
                            *dst = u64::from_le_bytes(chunk.try_into().unwrap());
                        }
                    }
                }
                let mut resolved_colors = [const { None }; 8];
                for i in 0..count {
                    if addrs[i] != 0 {
                        resolved_colors[i] = Some(textures.texture(addrs[i], views[i])?);
                    }
                }
                let depth = (x[4] != 0)
                    .then(|| textures.texture(x[4], x[5]))
                    .transpose()?;
                buffer.charge(16)?;
                let draft = buffer.draft()?;
                let color_start = draft.opt_textures.len() as u32;
                for item in resolved_colors.into_iter().take(count) {
                    draft.opt_textures.push(item);
                }
                let depth_idx = if let Some(d) = depth {
                    let idx = draft.opt_textures.len() as u32;
                    draft.opt_textures.push(Some(d));
                    idx
                } else {
                    u32::MAX
                };
                draft.cmds.push(Cmd::SetTargets {
                    color_start,
                    color_count: count as u8,
                    depth_idx,
                });
            }
            "nvnCommandBufferBindShadingRateImage" => {
                let tex = (x[1] != 0)
                    .then(|| textures.texture(x[1], x[2]))
                    .transpose()?;
                buffer.charge(16)?;
                let draft = buffer.draft()?;
                let idx = if let Some(t) = tex {
                    let idx = draft.opt_textures.len() as u32;
                    draft.opt_textures.push(Some(t));
                    idx
                } else {
                    u32::MAX
                };
                draft.cmds.push(Cmd::SetRateImage(idx));
            }
            _ => return Err(fault(("unsupported NVN texture recorder operation", name))),
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::graphics) enum LocalOp {
    RegisterLocal,
    GraphicsLocal,
    Draw,
    Dispatch,
    Clear,
    DeferHandles,
    CallOrCopy,
    EndRecording,
    BeginRecording,
    Barrier,
    Lifecycle,
    Other,
}

impl LocalOp {
    pub(in crate::graphics) const fn named(name: &str) -> Self {
        use LocalOp as O;
        match name.as_bytes() {
            b"nvnCommandBufferBindUniformBuffers"
            | b"nvnCommandBufferBindStorageBuffers"
            | b"nvnCommandBufferBindUniformBuffersDeferred"
            | b"nvnCommandBufferBindStorageBuffersDeferred"
            | b"nvnCommandBufferBindTextures"
            | b"nvnCommandBufferBindImages"
            | b"nvnCommandBufferBindSeparateTextures"
            | b"nvnCommandBufferBindSeparateSamplers"
            | b"nvnCommandBufferPushComputeConstants"
            | b"nvnCommandBufferPushGraphicsConstants" => O::RegisterLocal,
            b"nvnCommandBufferDrawElements"
            | b"nvnCommandBufferDrawArrays"
            | b"nvnCommandBufferDrawElementsInstanced"
            | b"nvnCommandBufferDrawArraysInstanced"
            | b"nvnCommandBufferDrawElementsBaseVertex"
            | b"nvnCommandBufferDrawElementsIndirect"
            | b"nvnCommandBufferDrawArraysIndirect"
            | b"nvnCommandBufferDrawMeshTasks"
            | b"nvnCommandBufferDrawMeshTasks3D"
            | b"nvnCommandBufferDrawMeshTasksIndirect"
            | b"nvnCommandBufferDrawMeshTasks3DIndirect" => O::Draw,
            b"nvnCommandBufferDispatchCompute" | b"nvnCommandBufferDispatchComputeIndirect" => {
                O::Dispatch
            }
            b"nvnCommandBufferClearColor"
            | b"nvnCommandBufferClearColori"
            | b"nvnCommandBufferClearColorui"
            | b"nvnCommandBufferClearDepthStencil" => O::Clear,
            b"nvnCommandBufferBindBlendState"
            | b"nvnCommandBufferBindDepthStencilState"
            | b"nvnCommandBufferBindColorState"
            | b"nvnCommandBufferBindChannelMaskState"
            | b"nvnCommandBufferBindPolygonState"
            | b"nvnCommandBufferBindMultisampleState"
            | b"nvnCommandBufferBindVertexBuffers"
            | b"nvnCommandBufferBindVertexAttribState"
            | b"nvnCommandBufferBindVertexStreamState"
            | b"nvnCommandBufferSetViewport"
            | b"nvnCommandBufferSetViewports"
            | b"nvnCommandBufferSetScissors"
            | b"nvnCommandBufferSetDepthRange"
            | b"nvnCommandBufferSetDepthRanges"
            | b"nvnCommandBufferSetDepthBounds"
            | b"nvnCommandBufferSetBlendColor"
            | b"nvnCommandBufferSetAlphaRef"
            | b"nvnCommandBufferSetLineWidth"
            | b"nvnCommandBufferSetPointSize"
            | b"nvnCommandBufferSetPolygonOffsetClamp"
            | b"nvnCommandBufferSetStencilValueMask"
            | b"nvnCommandBufferSetStencilMask"
            | b"nvnCommandBufferSetStencilRef"
            | b"nvnCommandBufferSetRenderEnableConditional"
            | b"nvnCommandBufferShadingRateImagePalette" => O::GraphicsLocal,
            b"nvnCommandBufferBindTexturesDeferred"
            | b"nvnCommandBufferBindImagesDeferred"
            | b"nvnCommandBufferBindSeparateTexturesDeferred"
            | b"nvnCommandBufferBindSeparateSamplersDeferred" => O::DeferHandles,
            b"nvnCommandBufferCallCommands" | b"nvnCommandBufferCopyCommands" => O::CallOrCopy,
            b"nvnCommandBufferEndRecording" => O::EndRecording,
            b"nvnCommandBufferBeginRecording" => O::BeginRecording,
            b"nvnCommandBufferBarrier" => O::Barrier,
            b"nvnCommandBufferFinalize" | b"nvnCommandBufferAddControlMemory" => O::Lifecycle,
            _ => O::Other,
        }
    }
}

pub(in crate::graphics) fn record_local(
    recorder: &mut Recorder,
    book: &Mutex<Recorders>,
    lists: &ListMap,
    expected: &Arc<RecorderOwner>,
    call: &mut Call<'_>,
    name: &str,
    scalar: Option<ScalarOperation>,
    local_op: LocalOp,
) -> Result<(), BootFault> {
    if let Some(operation) = scalar {
        return operation.record(recorder.buffer(call.cpu.x[0])?, call);
    }
    let x = call.cpu.x;
    let address = x[0];
    match local_op {
        LocalOp::RegisterLocal => {
            let op = &name["nvnCommandBuffer".len()..];
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            record_register_op(buffer, call, op)?;
            buffer.charge(16)?;
            return Ok(());
        }
        LocalOp::GraphicsLocal => {
            let op = &name["nvnCommandBuffer".len()..];
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            record_graphics_op(buffer, call, op)?;
            buffer.charge(16)?;
            return Ok(());
        }
        LocalOp::Draw => {
            let draw =
                Draw::decode(call, name)?.ok_or_else(|| fault(("unsupported NVN draw", name)))?;
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            buffer.push_cmd(Cmd::Draw(draw))?;
            recorder.counts.draw_launches += 1;
            return Ok(());
        }
        LocalOp::Dispatch => {
            let cmd = match name {
                "nvnCommandBufferDispatchCompute" => {
                    let mut groups = [0; 3];
                    for (out, word) in groups.iter_mut().zip(&x[1..4]) {
                        *out = u32::try_from(*word as i32)
                            .map_err(|_| fault("negative NVN dispatch size"))?;
                    }
                    Cmd::Dispatch(groups)
                }
                "nvnCommandBufferDispatchComputeIndirect" => Cmd::DispatchIndirect(x[1]),
                _ => return Err(fault(("unsupported NVN dispatch", name))),
            };
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(24) {
                return buffer.refill_command(call, 24);
            }
            buffer.charge(24)?;
            buffer.push_cmd(cmd)?;
            recorder.counts.dispatch_launches += 1;
            return Ok(());
        }
        LocalOp::Clear => {
            let clear =
                Clear::decode(call, name)?.ok_or_else(|| fault(("unsupported NVN clear", name)))?;
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            let draft = buffer.draft()?;
            let idx = draft.clears.len() as u32;
            draft.clears.push(clear);
            draft.cmds.push(Cmd::Clear(idx));
            recorder.counts.clear_launches += 1;
            return Ok(());
        }
        LocalOp::DeferHandles => {
            let stage = count(x[1], 7)? as u8;
            let (kind, limit) = descriptor_slots(name);
            let first = count(x[2], limit)?;
            let n = count(x[3], limit - first)?;
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            if n > 0 {
                add(x[4], (n * 8 - 1) as u64)?;
            }
            buffer.charge(16)?;
            if n > 0 {
                let draft = buffer.draft()?;
                for index in 0..n {
                    draft.deferred_addrs.insert(x[4] + (index * 8) as u64);
                }
                draft.cmds.push(Cmd::BindHandlesDeferred {
                    stage,
                    kind,
                    first: first as u8,
                    count: n as u8,
                    addr: x[4],
                });
            }
            return Ok(());
        }
        LocalOp::CallOrCopy => {
            let called = super::handles_from_map(lists, call)?;
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !called.is_empty() {
                let copy = name == "nvnCommandBufferCopyCommands";
                let mut bytes = 0u64;
                for list in &called {
                    if !buffer.device.same_device(&list.device) {
                        return Err(fault("NVN called command list belongs to another device"));
                    }
                    if copy {
                        bytes = add(bytes, list.command_bytes)?;
                    }
                }
                if copy {
                    if !buffer.can_charge(bytes) {
                        return buffer.refill_command(call, bytes);
                    }
                    buffer.charge(bytes)?;
                }
                let draft = buffer.draft()?;
                for list in called {
                    draft
                        .deferred_addrs
                        .extend(list.deferred_addrs.iter().copied());
                    let idx = draft.lists.len() as u32;
                    draft.lists.push(list);
                    draft.cmds.push(Cmd::CallList(idx));
                }
            }
            return Ok(());
        }
        LocalOp::EndRecording => {
            let Recorder { buffer, counts } = recorder;
            let buffer = buffer
                .as_mut()
                .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
            buffer.draft()?;
            if buffer.control_size == 0 && buffer.control_callback && buffer.callback != 0 {
                call.defer_retry(buffer.callback, buffer.callback_args(address, true))?;
                return Ok(());
            }
            let id = crate::graphics::native_backend::with_owner_marked(
                call.cpu,
                book,
                "NVN recorder registry",
                |state, cpu, waited| {
                    state.note_registry(waited);
                    let id = add(state.next_handle, 1)?;
                    let used = add(buffer.control_used, CONTROL_RECORDING)?;
                    let pos = if buffer.control_used < buffer.control_size {
                        buffer.control_used
                    } else {
                        0
                    };
                    let owner = (buffer.control_base != 0)
                        .then(|| add(buffer.control_base, pos))
                        .transpose()?;
                    crate::graphics::native_backend::write_guest(
                        add(address, 4)?,
                        &0u32.to_le_bytes(),
                    )?;
                    let _ = cpu;
                    state.next_handle = id;
                    if let Some(owner) = owner {
                        state.control_owners.entry(owner).or_default().insert(id);
                    }
                    buffer.control_used = used;
                    let draft = buffer.open.take().unwrap();
                    state
                        .lists
                        .insert(id, Arc::new(draft.finish(id, buffer.device.clone(), owner)));
                    state.recording.include(std::mem::take(counts));
                    state.sealed_handles += 1;
                    Ok(id)
                },
            )?;
            call.cpu.x[0] = id;
            return Ok(());
        }
        LocalOp::BeginRecording => {
            let buffer = recorder.buffer(address)?;
            if buffer.open.is_some() {
                return Err(fault(("NVN command buffer is already recording", address)));
            }
            call.write(add(address, 4)?, &1u32.to_le_bytes())?;
            buffer.open = Some(Draft::new(buffer.engine));
            if buffer.command_size == 0 && buffer.command_callback && buffer.callback != 0 {
                call.defer_callback(buffer.callback, buffer.callback_args(address, false))?;
            }
            return Ok(());
        }
        LocalOp::Barrier => {
            let buffer = recorder.buffer(address)?;
            buffer.draft()?;
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            if x[1] as u32 != 0 {
                buffer.push_cmd(Cmd::Barrier(nvn::Barrier::guest(x[1] as u32)))?;
            }
            return Ok(());
        }
        LocalOp::Lifecycle => {
            match name {
                "nvnCommandBufferFinalize" => {
                    if recorder.buffer(address)?.open.is_some() {
                        return Err(fault(("finalizing an open NVN command buffer", address)));
                    }
                    call.write(address, &[0; 4])?;
                    let retired = crate::graphics::native_backend::with_owner_marked(
                        call.cpu,
                        book,
                        "NVN recorder registry",
                        |state, _, waited| {
                            state.note_registry(waited);
                            let current = state
                                .buffers
                                .get(&address)
                                .filter(|current| Arc::ptr_eq(current, expected))
                                .ok_or_else(|| {
                                    fault(("retired NVN command buffer incarnation", address))
                                })?;
                            current.retire();
                            let buffer = recorder.buffer.take();
                            state
                                .recording
                                .include(std::mem::take(&mut recorder.counts));
                            let entry = state.buffers.remove(&address);
                            Ok((buffer, entry))
                        },
                    )?;
                    drop(retired);
                }
                "nvnCommandBufferAddControlMemory" => {
                    let buffer = recorder.buffer(address)?;
                    let end = add(x[1], x[2])?;
                    let retired = crate::graphics::native_backend::with_owner_marked(
                        call.cpu,
                        book,
                        "NVN recorder registry",
                        |state, _, waited| {
                            state.note_registry(waited);
                            let keys: Vec<_> = state
                                .control_owners
                                .range(x[1]..end)
                                .map(|(&key, _)| key)
                                .collect();
                            let mut retired = Vec::new();
                            for key in keys {
                                for handle in state.control_owners.remove(&key).unwrap() {
                                    if let Some(list) = state.lists.remove(handle) {
                                        state.retired_handles += 1;
                                        retired.push(list);
                                    }
                                }
                            }
                            Ok(retired)
                        },
                    )?;
                    buffer.control_base = x[1];
                    buffer.control_size = x[2];
                    buffer.control_used = 0;
                    if !retired.is_empty() {
                        offload_drop(retired);
                    }
                }
                _ => unreachable!(),
            }
            return Ok(());
        }
        LocalOp::Other => {}
    }

    let Some(op) = name.strip_prefix("nvnCommandBuffer") else {
        return Err(fault(("unsupported NVN recorder operation", name)));
    };
    let buffer = recorder.buffer(address)?;
    let result = match op {
        "SetRecordingMode" => {
            let engine = count(x[1], 4)? as u8;
            call.write(add(address, 0x18)?, &u32::from(engine).to_le_bytes())?;
            buffer.engine = engine;
            if let Some(draft) = buffer.open.as_mut() {
                draft.cmds.push(Cmd::Engine(engine));
            }
            None
        }
        "SetComputeOverlapMode" | "SetComputeWorkloadPriority" => {
            buffer.draft()?;
            if !buffer.can_charge(8) {
                return buffer.refill_command(call, 8);
            }
            buffer.charge(8)?;
            None
        }
        "SetConservativeRasterEnable" | "SetConservativeRasterDilate" => {
            let ordinary = if op.ends_with("Enable") {
                x[1] as u8 == 0
            } else {
                f32::from_bits(call.cpu.v[0] as u32) == 0.
            };
            if !ordinary {
                return Err(fault(
                    "NVN conservative rasterization is not enabled on the Vulkan device",
                ));
            }
            buffer.draft()?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            buffer.charge(16)?;
            None
        }
        "ResetCounter" | "ReportCounter" => {
            buffer.draft()?;
            let selector = x[1] as u32;
            let addr = x[2];
            let (bytes, cmd) = match op {
                "ResetCounter" => match selector {
                    0 | 16 => (16u64, None),
                    1 => (16, Some(Cmd::CounterSamplesReset)),
                    _ => {
                        return Err(fault((
                            "NVN graphics counter reset is not qualified",
                            selector,
                        )));
                    }
                },
                "ReportCounter" => {
                    if !matches!(selector, 0 | 1 | 16) {
                        return Err(fault((
                            "NVN graphics counter report is not qualified",
                            selector,
                        )));
                    }
                    if addr % 16 != 0 {
                        return Err(fault(("unaligned NVN timestamp report", addr)));
                    }
                    (
                        24,
                        Some(if selector == 1 {
                            Cmd::CounterSamplesReport(addr)
                        } else {
                            Cmd::CounterTimestamp {
                                address: addr,
                                top: selector == 16,
                            }
                        }),
                    )
                }
                _ => unreachable!(),
            };
            if !buffer.can_charge(bytes) {
                return buffer.refill_command(call, bytes);
            }
            buffer.charge(bytes)?;
            if let Some(cmd) = cmd {
                buffer.push_cmd(cmd)?;
            }
            None
        }
        "SetTiledCacheAction" | "SetTiledCacheTileSize" => {
            buffer.draft()?;
            let action = op
                .ends_with("Action")
                .then(|| nvn::Barrier::tiled_cache(x[1] as u32).map_err(fault))
                .transpose()?;
            if !buffer.can_charge(8) {
                return buffer.refill_command(call, 8);
            }
            buffer.charge(8)?;
            if let Some(action) = action {
                buffer.push_cmd(Cmd::Barrier(action))?;
            }
            None
        }
        "SetCopyRowStride" | "SetCopyImageStride" => {
            buffer.draft()?;
            let stride =
                u64::try_from(x[1] as i64).map_err(|_| fault("negative NVN texture copy pitch"))?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            buffer.charge(16)?;
            buffer.push_cmd(if op.ends_with("RowStride") {
                Cmd::CopyRowStride(stride)
            } else {
                Cmd::CopyImageStride(stride)
            })?;
            None
        }
        "SetMemoryCallback" => {
            call.write(add(address, 0x30)?, &x[1].to_le_bytes())?;
            buffer.callback = x[1];
            None
        }
        "SetMemoryCallbackData" => {
            call.write(add(address, 0x38)?, &x[1].to_le_bytes())?;
            buffer.callback_data = x[1];
            None
        }
        "GetMemoryCallback" => Some(buffer.callback),
        "GetMemoryCallbackData" => Some(buffer.callback_data),
        "SetCommandMemoryCallbackEnabled" => {
            buffer.command_callback = x[1] as u8 != 0;
            None
        }
        "SetControlMemoryCallbackEnabled" => {
            buffer.control_callback = x[1] as u8 != 0;
            None
        }
        "GetCommandMemorySize" => Some(buffer.command_size),
        "GetCommandMemoryUsed" => Some(buffer.command_used),
        "GetCommandMemoryFree" => Some(buffer.command_free()),
        "GetControlMemorySize" => Some(buffer.control_size),
        "GetControlMemoryUsed" => Some(buffer.control_used.min(buffer.control_size)),
        "GetControlMemoryFree" => Some(buffer.control_size.saturating_sub(buffer.control_used)),
        "IsRecording" => Some(u64::from(buffer.open.is_some())),
        _ => return Err(fault(("unsupported NVN recorder operation", name))),
    };
    if let Some(value) = result {
        call.cpu.x[0] = value;
    }
    Ok(())
}

pub(in crate::graphics) fn record_native(
    guest: &mut GuestDevice,
    recorder: &mut Recorder,
    call: &mut Call<'_>,
    name: &str,
    event: RecorderEvent,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let address = x[0];
    let buffer = recorder.buffer(address)?;
    buffer.draft()?;
    if event.0.is_some() {
        record_event(recorder, call, event)?;
        return Ok(true);
    }
    match name {
        "nvnCommandBufferFenceSync" | "nvnCommandBufferWaitSync" => {
            let sync = guest
                .commands
                .syncs
                .get(&x[1])
                .cloned()
                .ok_or_else(|| fault(("invalid NVN sync", x[1])))?;
            if name.ends_with("FenceSync") {
                super::queue::fence_parameters(x[2], x[3])?;
            }
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16).map(|()| true);
            }
            buffer.charge(16)?;
            let draft = buffer.draft()?;
            let idx = draft.syncs.len() as u32;
            draft.syncs.push(sync);
            draft.cmds.push(if name.ends_with("FenceSync") {
                Cmd::FenceSync(idx)
            } else {
                Cmd::WaitSync(idx)
            });
            Ok(true)
        }
        "nvnCommandBufferCopyBufferToBuffer" => {
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32).map(|()| true);
            }
            buffer.charge(32)?;
            buffer.push_cmd(Cmd::CopyBuffer {
                src: x[1],
                dst: x[2],
                size: x[3],
            })?;
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn descriptor_slots(name: &str) -> (DeferredKind, usize) {
    if name.contains("Image") {
        (DeferredKind::Image, 32)
    } else if name.contains("Sampler") {
        (DeferredKind::Sampler, 128)
    } else {
        (DeferredKind::Texture, 128)
    }
}

fn record_register_op(buffer: &mut Buffer, call: &Call<'_>, op: &str) -> Result<(), BootFault> {
    let x = call.cpu.x;
    match op {
        "BindUniformBuffers"
        | "BindStorageBuffers"
        | "BindUniformBuffersDeferred"
        | "BindStorageBuffersDeferred" => {
            let stage = count(x[1], 7)? as u8;
            let uniform = op.as_bytes()[4] == b'U';
            let limit = if uniform { 18 } else { 16 };
            let first = count(x[2], limit)?;
            let n = count(x[3], limit - first)?;
            if n != 0 {
                let mut raw = [0u8; 18 * 16];
                call.read_into(x[4], &mut raw[..n * 16])?;
                let draft = buffer.draft()?;
                let range_idx = draft.ranges.len() as u32;
                for row in raw[..n * 16].chunks_exact(16) {
                    let address = u64::from_le_bytes(row[..8].try_into().unwrap());
                    let size = u64::from_le_bytes(row[8..].try_into().unwrap());
                    draft.ranges.push(effective_buffer(address, size, uniform)?);
                }
                draft.cmds.push(Cmd::BindBuffers {
                    stage,
                    uniform,
                    first: first as u8,
                    count: n as u8,
                    range_idx,
                });
            }
        }
        "BindTextures" | "BindImages" | "BindSeparateTextures" | "BindSeparateSamplers" => {
            let stage = count(x[1], 7)? as u8;
            let (kind, limit) = descriptor_slots(op);
            let first = count(x[2], limit)?;
            let n = count(x[3], limit - first)?;
            if n != 0 {
                let raw = call.read(x[4], n * 8)?;
                let draft = buffer.draft()?;
                let handle_idx = draft.handles.len() as u32;
                for chunk in raw.chunks_exact(8) {
                    draft
                        .handles
                        .push(u64::from_le_bytes(chunk.try_into().unwrap()));
                }
                draft.cmds.push(Cmd::BindHandles {
                    stage,
                    kind,
                    first: first as u8,
                    count: n as u8,
                    handle_idx,
                });
            }
        }
        "PushComputeConstants" | "PushGraphicsConstants" => {
            let offset = count(x[2], 256)?;
            let n = count(x[3], 256 - offset)?;
            if offset % 4 != 0 || n % 4 != 0 {
                return Err(fault("unaligned NVN constant push"));
            }
            if n != 0 {
                let compute = op.as_bytes()[4] == b'C';
                let bank = (x[1] & 7) as u8;
                let stages_mask = if compute { 32 } else { 255 ^ 32 };
                let mut raw = [0u8; 256];
                call.read_into(x[4], &mut raw[..n])?;
                let draft = buffer.draft()?;
                let bytes_off = draft.push_bytes(&raw[..n]);
                draft.cmds.push(Cmd::PushConstants {
                    stages_mask,
                    bank,
                    first_word: (offset / 4) as u8,
                    word_count: (n / 4) as u8,
                    bytes_off,
                });
            }
        }
        _ => return Err(fault(("unsupported NVN register recorder operation", op))),
    }
    Ok(())
}

fn record_graphics_op(buffer: &mut Buffer, call: &Call<'_>, op: &str) -> Result<(), BootFault> {
    let x = call.cpu.x;
    let float = |index: usize| f32::from_bits(call.cpu.v[index] as u32);
    let draft = buffer.draft()?;
    let cmd = match op {
        "BindBlendState" => Cmd::BindBlendState(u64::from_le_bytes(call.read_array(x[1])?)),
        "BindDepthStencilState" => {
            Cmd::BindDepthStencilState(u64::from_le_bytes(call.read_array(x[1])?))
        }
        "BindColorState" => Cmd::BindColorState(u32::from_le_bytes(call.read_array(x[1])?)),
        "BindChannelMaskState" => {
            Cmd::BindChannelMaskState(u32::from_le_bytes(call.read_array(x[1])?))
        }
        "BindPolygonState" => Cmd::BindPolygonState(u32::from_le_bytes(call.read_array(x[1])?)),
        "BindMultisampleState" => {
            let state: [u8; 10] = call.read_array(x[1])?;
            if state[1] > 1
                || state[4] > 1
                || state[5..].iter().any(|&b| b != 0)
                || (state[2] != 0 && state[3] != 0)
            {
                return Err(fault("unsupported NVN multisample coverage state"));
            }
            Cmd::BindMultisampleAlphaToCoverage(state[2] != 0)
        }
        "BindVertexBuffers" => {
            let first = count(x[1], 16)?;
            let n = count(x[2], 16 - first)?;
            if n == 0 {
                return Ok(());
            }
            let mut raw = [0u8; 16 * 16];
            call.read_into(x[3], &mut raw[..n * 16])?;
            let range_idx = draft.ranges.len() as u32;
            for bytes in raw[..n * 16].chunks_exact(16) {
                draft.ranges.push(Range {
                    address: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                    size: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
                });
            }
            Cmd::BindVertexBuffers {
                first: first as u8,
                count: n as u8,
                range_idx,
            }
        }
        "BindVertexAttribState" => {
            let n = count(x[1], 16)?;
            let mut raw = [0u8; 64];
            if n != 0 {
                call.read_into(x[2], &mut raw[..n * 4])?;
            }
            Cmd::BindVertexAttribState(draft.push_bytes(&raw))
        }
        "BindVertexStreamState" => {
            let n = count(x[1], 16)?;
            let mut raw = [0u8; 128];
            if n != 0 {
                let mut src = [0u8; 128];
                call.read_into(x[2], &mut src[..n * 8])?;
                for (i, bytes) in src[..n * 8].chunks_exact(8).enumerate() {
                    let s = Stream {
                        stride: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                        divisor: u32::from_le_bytes(bytes[4..].try_into().unwrap()),
                    };
                    raw[i * 8..i * 8 + 4].copy_from_slice(&s.stride.to_le_bytes());
                    raw[i * 8 + 4..i * 8 + 8].copy_from_slice(&s.divisor.to_le_bytes());
                }
            }
            Cmd::BindVertexStreamState(draft.push_bytes(&raw))
        }
        "SetViewport" => Cmd::SetViewport([
            x[1] as i32 as f32,
            x[2] as i32 as f32,
            x[3] as i32 as f32,
            x[4] as i32 as f32,
        ]),
        "SetViewports" => {
            if x[1] != 0 || x[2] != 1 {
                return Err(fault("NVN multiple viewports require Vulkan multiViewport"));
            }
            Cmd::SetViewport(super::graphics::floats(call, x[3])?)
        }
        "SetScissors" => {
            if x[1] != 0 || x[2] != 1 {
                return Err(fault("NVN multiple scissors require Vulkan multiViewport"));
            }
            Cmd::SetScissor(super::graphics::words(call, x[3])?.map(|n| n as i32))
        }
        "SetDepthRange" => Cmd::SetDepthRange([float(0), float(1)]),
        "SetDepthRanges" => {
            if x[1] != 0 || x[2] != 1 {
                return Err(fault(
                    "NVN multiple depth ranges require Vulkan multiViewport",
                ));
            }
            let raw: [u8; 8] = call.read_array(x[3])?;
            Cmd::SetDepthRange([
                f32::from_le_bytes(raw[..4].try_into().unwrap()),
                f32::from_le_bytes(raw[4..].try_into().unwrap()),
            ])
        }
        "SetRenderEnableConditional" => {
            Cmd::SetRenderMode(RenderMode::Conditional(Condition::new(x[1] as u32, x[2])?))
        }
        "ShadingRateImagePalette" => {
            let (index, word) = super::graphics::Graphics::decode_palette(call)?;
            Cmd::SetPalette {
                index: index as u8,
                word,
            }
        }
        "SetDepthBounds" => {
            let val = if x[1] as u8 != 0 {
                let limits = [float(0), float(1)];
                if !limits.iter().all(|x| (0.0..=1.0).contains(x)) {
                    return Err(fault("NVN depth bounds outside the enabled Vulkan range"));
                }
                Some(limits.map(f32::to_bits))
            } else {
                None
            };
            Cmd::SetDepthBounds(val)
        }
        "SetBlendColor" => Cmd::SetBlendColor(super::graphics::floats(call, x[1])?),
        "SetAlphaRef" => Cmd::SetAlphaRef(float(0)),
        "SetLineWidth" => {
            let val = float(0);
            if !(val.is_finite() && val > 0.) {
                return Err(fault("invalid NVN raster width"));
            }
            Cmd::SetLineWidth(val)
        }
        "SetPointSize" => {
            let val = float(0);
            if !(val.is_finite() && val > 0.) {
                return Err(fault("invalid NVN raster width"));
            }
            Cmd::SetPointSize(val)
        }
        "SetPolygonOffsetClamp" => Cmd::SetDepthBias([float(1), float(2), float(0)]),
        "SetStencilValueMask" | "SetStencilMask" | "SetStencilRef" => {
            let faces = count(x[1], 3)? as u8;
            if faces == 0 {
                return Err(fault("NVN stencil setter requires a face"));
            }
            let field = match op {
                "SetStencilValueMask" => 0,
                "SetStencilMask" => 1,
                _ => 2,
            };
            Cmd::SetStencil {
                field,
                faces,
                val: Some(x[2] as u32),
            }
        }
        _ => return Err(fault(("unsupported NVN graphics recorder operation", op))),
    };
    draft.cmds.push(cmd);
    Ok(())
}
