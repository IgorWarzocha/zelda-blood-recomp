use super::{
    BootFault, Call, DeviceRef, GuestDevice, Point, add,
    counter::Counter,
    events, fault, handles_from_map,
    list::{Context, Draft, Launch, Part},
    texture_copy,
    transfer::Transfer,
};
use std::sync::Arc;
mod calls {
    //! List assembly and logical sealing stay on the original recorder and handle book.
    use super::{Call, Part, Recorder, add, fault, handles_from_map, lifecycle};
    use crate::{
        fault::BootFault,
        graphics::guest_commands::{ListMap, Recorders},
    };
    use std::sync::Mutex;

    pub(super) fn local(
        recorder: &mut Recorder,
        book: &Mutex<Recorders>,
        lists: &ListMap,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let called = match name {
            "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => {
                // Preserve child-handle errors before an invalid or tombstoned
                // target, and retain exact immutable lists via shared RwLock.
                Some(handles_from_map(lists, call)?)
            }
            "nvnCommandBufferEndRecording" => None,
            _ => return Ok(false),
        };
        let address = call.cpu.x[0];
        let Recorder { buffer, counts } = recorder;
        let buffer = buffer
            .as_mut()
            .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
        buffer.list()?;
        if let Some(called) = called {
            if !called.is_empty() {
                let copy = name == "nvnCommandBufferCopyCommands";
                let mut bytes = 0;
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
                        buffer.refill_command(call, bytes)?;
                        return Ok(true);
                    }
                    buffer.charge(bytes)?;
                }
                buffer.seal_chunk()?;
                buffer.settle_scalars();
                for list in called {
                    let draft = buffer.list()?;
                    let prefix = draft.context.clone();
                    draft.sources.extend(list.sources.iter().copied());
                    draft.context = draft.context.apply(&list.patch);
                    draft.has_draw |= list.has_draw();
                    draft.parts.push(Part::Call { list, prefix });
                }
            }
        } else {
            if buffer.control_size == 0 && buffer.control_callback && buffer.callback != 0 {
                call.defer_retry(buffer.callback, buffer.callback_args(address, true))?;
                return Ok(true);
            }
            buffer.seal_chunk()?;
            buffer.settle_scalars();
            let id = lifecycle::finish(buffer, counts, book, call, address)?;
            call.cpu.x[0] = id;
        }
        Ok(true)
    }
}
mod launch;
mod lifecycle;
mod local;
mod owner;
mod resources;
mod scalar;
mod selection {
    //! One current SDK recorder per host thread, qualified by its original book.
    //! Weak identities retain neither the registry contents nor a recording graph.
    use super::RecorderOwner;
    use crate::graphics::guest_commands::Recorders;
    use std::{
        cell::RefCell,
        sync::{Arc, Mutex, Weak},
    };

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
            // The weak book identity keeps its allocation from being reused, even
            // after all registry values have gone. An equal address is insufficient.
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
}
mod settings {
    //! Recorder settings whose values need no live device or resource owner.
    use super::{Buffer, Call, Part, Point, add, fault};
    use crate::fault::BootFault;

    pub(super) fn record(
        buffer: &mut Buffer,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<bool, BootFault> {
        let x = &call.cpu.x;
        let bytes = match name {
            "nvnCommandBufferSetRecordingMode" => {
                let engine = super::super::count(x[1], 4)? as u8;
                call.write(add(x[0], 0x18)?, &u32::from(engine).to_le_bytes())?;
                buffer.engine = engine;
                if buffer.open.is_some() {
                    buffer.seal_chunk()?;
                    buffer
                        .list()?
                        .parts
                        .push(Part::Point(Point::Engine(engine)));
                }
                return Ok(true);
            }
            "nvnCommandBufferSetComputeOverlapMode"
            | "nvnCommandBufferSetComputeWorkloadPriority" => {
                // Both guest engines use the same native queue and fixed priority.
                8
            }
            "nvnCommandBufferSetConservativeRasterEnable"
            | "nvnCommandBufferSetConservativeRasterDilate" => {
                let ordinary = match name {
                    "nvnCommandBufferSetConservativeRasterEnable" => x[1] as u8 == 0,
                    _ => f32::from_bits(call.cpu.v[0] as u32) == 0.,
                };
                if !ordinary {
                    return Err(fault(
                        "NVN conservative rasterization is not enabled on the Vulkan device",
                    ));
                }
                16
            }
            _ => return Ok(false),
        };
        if !buffer.can_charge(bytes) {
            buffer.refill_command(call, bytes)?;
        } else {
            buffer.charge(bytes)?;
        }
        Ok(true)
    }
}
pub(in crate::graphics) use lifecycle::initialize as initialize_native;
pub(in crate::graphics) use lifecycle::initialize_shared as initialize_native_shared;
pub(in crate::graphics) use lifecycle::offload_drop;
pub(in crate::graphics) use local::{LocalOp, record_local};
pub(super) use owner::Counts;
pub(crate) use owner::Recorder;
pub(in crate::graphics) use owner::RecorderOwner;
pub(in crate::graphics) use resources::Resources as RecorderResources;
pub(crate) use scalar::Decline;
pub(in crate::graphics) use scalar::ScalarOperation;
pub(in crate::graphics) use selection::{cached_recorder, retain_recorder};

const COMMAND_MIN: u64 = 512;
const CONTROL_MIN: u64 = 256;
const CONTROL_RECORDING: u64 = 64;

pub(super) struct Buffer {
    device: DeviceRef,
    sealing: nvn::Sealing,
    engine: u8,
    callback: u64,
    callback_data: u64,
    command_callback: bool,
    control_callback: bool,
    // Size is the SDK declaration. Only a supplied pool has bytes which
    // GetUsed may advance the guest's real cursor over.
    command_size: u64,
    command_capacity: Option<u64>,
    command_used: u64,
    control_base: u64,
    control_size: u64,
    control_used: u64,
    open: Option<Draft>,
    scalars: scalar::Segment,
    recording: Option<nvn::Recording>,
    draw_sites: Vec<Arc<super::render::DrawTemplate>>,
    next_draw_site: usize,
    compute_sites: Vec<Arc<super::compute::Template>>,
    next_compute_site: usize,
    control_procedures: Option<super::list::procedures::Receipt>,
}

impl Buffer {
    fn new(device: DeviceRef, sealing: nvn::Sealing) -> Self {
        Self {
            device,
            sealing,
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
            scalars: scalar::Segment::new(),
            recording: None,
            draw_sites: Vec::new(),
            next_draw_site: 0,
            compute_sites: Vec::new(),
            next_compute_site: 0,
            control_procedures: Default::default(),
        }
    }

    fn list(&mut self) -> Result<&mut Draft, BootFault> {
        self.open
            .as_mut()
            .ok_or_else(|| fault("NVN command buffer is not recording"))
    }

    fn charge(&mut self, bytes: u64) -> Result<(), BootFault> {
        debug_assert!(self.can_charge(bytes));
        let used = add(self.command_used, bytes)?;
        let list = self.list()?;
        list.command_bytes = add(list.command_bytes, bytes)?;
        self.command_used = used;
        Ok(())
    }

    fn command_free(&self) -> u64 {
        self.command_capacity
            .unwrap_or(self.command_size)
            .saturating_sub(self.command_used)
    }

    fn can_charge(&self, bytes: u64) -> bool {
        self.command_capacity.is_none() || bytes <= self.command_free()
    }

    fn refill_command(&self, call: &mut Call<'_>, bytes: u64) -> Result<(), BootFault> {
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

    fn seal_chunk(&mut self) -> Result<(), BootFault> {
        if let Some(recording) = self.recording.take() {
            let part = self.sealing.finish_linkable(recording).map_err(fault)?;
            self.list()?.parts.push(Part::Native(part));
        }
        Ok(())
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

/// Event selection precedes recorder errors and keeps its original backing.
pub(in crate::graphics) struct RecorderEvent(Option<events::Action>);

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
        events::Action::decode_shared(events, call, name).map(|event| Self(Some(event)))
    }

    pub(in crate::graphics) fn empty() -> Self {
        Self(None)
    }
}

/// Record a pre-captured NVN event wait/signal using only the per-buffer
/// recorder lock, completely off `owners.gpu`.
pub(in crate::graphics) fn record_event(
    recorder: &mut Recorder,
    call: &mut Call<'_>,
    event: RecorderEvent,
) -> Result<(), BootFault> {
    let address = call.cpu.x[0];
    let Recorder { buffer, .. } = recorder;
    let buffer = buffer
        .as_mut()
        .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
    let event = event.0.expect("captured recorder event");
    if !buffer.can_charge(24) {
        buffer.refill_command(call, 24)?;
        return Ok(());
    }
    buffer.charge(24)?;
    buffer.seal_chunk()?;
    buffer.list()?.parts.push(Part::Point(Point::Event(event)));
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
    /// Record deferred buffer upload/fill transfers using only the per-buffer
    /// recorder lock, completely off `owners.gpu`. Consecutive transfers
    /// coalesce into one `Launch::Transfer` part in exact guest order.
    pub(in crate::graphics) fn record_transfer(
        &mut self,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<(), BootFault> {
        let address = call.cpu.x[0];
        let buffer = self
            .buffer
            .as_mut()
            .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
        let Some(transfer) = Transfer::decode_deferred(call, name)? else {
            return Err(fault(("unsupported NVN transfer recorder operation", name)));
        };
        if !buffer.can_charge(32) {
            buffer.refill_command(call, 32)?;
            return Ok(());
        }
        buffer.charge(32)?;
        if buffer.recording.is_none()
            && let Some(Part::Launch {
                operation: Launch::Transfer(transfers),
                ..
            }) = buffer.list()?.parts.last_mut()
        {
            transfers.push(transfer);
            return Ok(());
        }
        buffer.launch(Launch::Transfer(vec![transfer]))
    }

    /// Record texture-binding and texture-transfer commands using only the
    /// per-buffer recorder lock and the shared `TextureObjects` RwLock, off `owners.gpu`.
    pub(in crate::graphics) fn record_texture(
        &mut self,
        textures: &crate::graphics::guest_memory::TextureObjects,
        call: &mut Call<'_>,
        name: &str,
    ) -> Result<(), BootFault> {
        let address = call.cpu.x[0];
        let buffer = self
            .buffer
            .as_mut()
            .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
        if let Some(copy) = texture_copy::Transfer::decode(textures, call, name)? {
            if !buffer.can_charge(32) {
                buffer.refill_command(call, 32)?;
                return Ok(());
            }
            buffer.charge(32)?;
            buffer.launch(Launch::Texture(Box::new(copy)))?;
            return Ok(());
        }
        let handled = buffer.set(call, |context, call| {
            if name == "nvnCommandBufferSetRenderTargets" {
                Arc::make_mut(&mut context.graphics).set_targets(textures, call)?;
                Ok(true)
            } else if name == "nvnCommandBufferBindShadingRateImage" {
                Arc::make_mut(&mut context.graphics).set_rate_image(textures, call)?;
                Ok(true)
            } else {
                Ok(false)
            }
        })?;
        if !handled {
            return Err(fault(("unsupported NVN texture recorder operation", name)));
        }
        Ok(())
    }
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
    let Recorder { buffer, .. } = recorder;
    let buffer = buffer
        .as_mut()
        .ok_or_else(|| fault(("retired NVN command buffer", address)))?;
    let device = &mut guest.device;
    macro_rules! charge {
        ($bytes:expr) => {{
            let bytes = $bytes;
            if !buffer.can_charge(bytes) {
                buffer.refill_command(call, bytes)?;
                return Ok(true);
            }
            buffer.charge(bytes)?;
        }};
    }
    if let Some(event) = event.0 {
        charge!(24);
        buffer.seal_chunk()?;
        buffer.list()?.parts.push(Part::Point(Point::Event(event)));
        return Ok(true);
    }
    let result = match name {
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
            charge!(16);
            buffer.seal_chunk()?;
            let point = if name.ends_with("FenceSync") {
                Point::Fence(sync)
            } else {
                Point::Wait(sync)
            };
            buffer.list()?.parts.push(Part::Point(point));
            None
        }
        _ => {
            if let Some(counter) = Counter::decode(call, name)? {
                charge!(counter.command_bytes());
                match counter {
                    Counter::ResetTimestamp => {}
                    Counter::Samples(address) => {
                        buffer.launch(Launch::Samples(address))?;
                    }
                    Counter::Timestamp { address, top } => {
                        buffer.launch(Launch::Timestamp { address, top })?;
                    }
                }
            } else if let Some(transfer) = Transfer::decode(call, name)? {
                charge!(32);
                let recording = buffer
                    .recording
                    .get_or_insert_with(|| device.begin_recording());
                device
                    .record(recording, |record| transfer.encode(record))
                    .map_err(fault)?;
            } else {
                return Ok(false);
            }
            None
        }
    };
    if let Some(result) = result {
        call.cpu.x[0] = result;
    }
    Ok(true)
}
