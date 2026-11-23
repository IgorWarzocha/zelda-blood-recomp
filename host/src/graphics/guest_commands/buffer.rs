use super::{
    BootFault, Call, DeviceRef, GuestDevice, Point, add,
    clear::Clear,
    compute::Dispatch,
    counter::Counter,
    draw_args::Draw,
    events, fault, handles,
    list::{Context, Draft, Launch, Part},
    texture_copy,
    transfer::Transfer,
};
use std::sync::Arc;
mod lifecycle;
mod local;
mod owner;
mod scalar;
mod selection;
pub(in crate::graphics) use local::record_local;
pub(super) use owner::Counts;
pub(crate) use owner::Recorder;
pub(in crate::graphics) use owner::RecorderOwner;
pub(crate) use scalar::Decline;
pub(in crate::graphics) use scalar::ScalarOperation;
pub(in crate::graphics) use selection::{cached_recorder, retain_recorder};

const COMMAND_MIN: u64 = 512;
const CONTROL_MIN: u64 = 256;
const CONTROL_RECORDING: u64 = 64;

pub(super) struct Buffer {
    device: DeviceRef,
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
    recording: Option<nvn::Recording>,
    draw_sites: Vec<Arc<super::render::DrawTemplate>>,
    next_draw_site: usize,
    compute_sites: Vec<Arc<super::compute::Template>>,
    next_compute_site: usize,
    control_procedures: Option<super::list::procedures::Receipt>,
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

    fn seal_chunk(&mut self, device: &nvn::Device) -> Result<(), BootFault> {
        if let Some(recording) = self.recording.take() {
            let part = device.finish_linkable(recording).map_err(fault)?;
            self.list()?.parts.push(Part::Native(part));
        }
        Ok(())
    }

    fn launch(&mut self, device: &nvn::Device, operation: Launch) -> Result<(), BootFault> {
        self.seal_chunk(device)?;
        self.list()?;
        let site = if matches!(operation, Launch::Draw(_)) {
            let ordinal = self.next_draw_site;
            if ordinal == self.draw_sites.len() {
                self.draw_sites
                    .push(Arc::new(super::render::DrawTemplate::default()));
            }
            self.next_draw_site += 1;
            Some(self.draw_sites[ordinal].clone())
        } else {
            None
        };
        let compute_site = if matches!(operation, Launch::Dispatch(_)) {
            let ordinal = self.next_compute_site;
            if ordinal == self.compute_sites.len() {
                self.compute_sites
                    .push(Arc::new(super::compute::Template::default()));
            }
            self.next_compute_site += 1;
            Some(self.compute_sites[ordinal].clone())
        } else {
            None
        };
        let draft = self.list()?;
        draft.parts.push(Part::Launch {
            operation,
            prefix: draft.context.clone(),
            site,
            compute_site,
        });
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

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let book = Arc::clone(&guest.commands.recorders);
    if name == "nvnCommandBufferInitialize" {
        return lifecycle::initialize(guest, &book, call);
    }
    let event = if matches!(
        name,
        "nvnCommandBufferWaitEvent" | "nvnCommandBufferSignalEvent"
    ) {
        Some(events::Action::decode(&guest.commands, call, name)?)
    } else {
        None
    };
    let address = call.cpu.x[0];
    let selected = cached_recorder(&book, address);
    let hit = selected.is_some();
    let recorder = match selected {
        Some(recorder) => recorder,
        None => {
            let recorder = call.with_owner(
                &book,
                "NVN recorder registry",
                |state, call, waited| match state.recorder(address, waited) {
                    Ok(recorder) => Ok(recorder),
                    Err(error) => {
                        // Preserve the prior child-handle error before an invalid
                        // target; live targets select children under their owner.
                        if matches!(
                            name,
                            "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands"
                        ) {
                            handles(state, call)?;
                        }
                        Err(error)
                    }
                },
            )?;
            retain_recorder(&book, address, &recorder);
            recorder
        }
    };
    call.with_owner(
        recorder.state(),
        "NVN command buffer",
        |recorder, call, waited| {
            recorder.note_native(waited, hit);
            invoke_owned(guest, &book, recorder, call, name, event)
        },
    )
}

fn invoke_owned(
    guest: &mut GuestDevice,
    book: &std::sync::Mutex<super::Recorders>,
    recorder: &mut Recorder,
    call: &mut Call<'_>,
    name: &str,
    event: Option<events::Action>,
) -> Result<bool, BootFault> {
    let x = call.cpu.x;
    let address = x[0];
    let called =
        match name {
            "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => Some(
                call.with_owner(book, "NVN recorder registry", |state, call, waited| {
                    state.note_registry(waited);
                    handles(state, call)
                })?,
            ),
            _ => None,
        };
    let Recorder { buffer, counts } = recorder;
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
    if let Some(event) = event {
        charge!(24);
        buffer.seal_chunk(device)?;
        buffer.list()?.parts.push(Part::Point(Point::Event(event)));
        return Ok(true);
    }
    let result = match name {
        "nvnCommandBufferSetRecordingMode" => {
            let engine = super::count(x[1], 4)? as u8;
            call.write(add(address, 0x18)?, &u32::from(engine).to_le_bytes())?;
            buffer.engine = engine;
            if buffer.open.is_some() {
                buffer.seal_chunk(device)?;
                buffer
                    .list()?
                    .parts
                    .push(Part::Point(Point::Engine(engine)));
            }
            None
        }

        "nvnCommandBufferAddCommandMemory" => {
            let capacity = if x[1] != 0 {
                if !x[2].is_multiple_of(4) {
                    return Err(fault(("unaligned NVN command memory offset", x[2])));
                }
                // Zelda supplies max(remaining, COMMAND_MIN) even at the
                // end of a pool. The minimum is a logical recorder budget,
                // not a lease on guest bytes: Vulkan owns all encoding memory.
                let checked = if x[3] == COMMAND_MIN { 1 } else { x[3] };
                Some(
                    guest
                        .resources
                        .pool_remaining(x[1], x[2], checked)?
                        .min(x[3]),
                )
            } else {
                // Zelda also records without a pool to measure a future
                // allocation. The nominal size cannot cap that measurement.
                None
            };
            buffer.command_size = x[3];
            buffer.command_capacity = capacity;
            buffer.command_used = 0;
            None
        }

        "nvnCommandBufferSetComputeOverlapMode" | "nvnCommandBufferSetComputeWorkloadPriority" => {
            // NVN selects a hardware compute lane or its QMD scheduling group.
            // We issue both engines on one Vulkan queue with a fixed priority;
            // the driver may overlap independent work on that queue.
            charge!(8);
            None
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
            charge!(16);
            None
        }
        "nvnCommandBufferSetShaderScratchMemory" => {
            buffer.list()?;
            if x[1] != 0 {
                guest.resources.pool_range(x[1], x[2], x[3])?;
            } else if x[2] != 0 || x[3] != 0 {
                return Err(fault("NVN shader scratch range has no memory pool"));
            }
            // Ampere local memory lowers to invocation-private SPIR-V. Vulkan
            // owns physical spill storage, not the guest's scratch allocation.
            charge!(24);
            None
        }

        "nvnCommandBufferEndRecording" => {
            buffer.list()?;
            if buffer.control_size == 0 && buffer.control_callback && buffer.callback != 0 {
                call.defer_retry(buffer.callback, buffer.callback_args(address, true))?;
                return Ok(true);
            }
            buffer.seal_chunk(device)?;
            let id = lifecycle::finish(buffer, counts, book, call, address)?;
            Some(id)
        }
        "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => {
            buffer.list()?;
            if let Some(called) = called.filter(|lists| !lists.is_empty()) {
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
                    charge!(bytes);
                }
                buffer.seal_chunk(device)?;
                for list in called {
                    let draft = buffer.list()?;
                    let prefix = draft.context.clone();
                    draft.sources.extend(list.sources.iter().copied());
                    draft.context = draft.context.apply(&list.patch);
                    draft.parts.push(Part::Call { list, prefix });
                }
            }
            None
        }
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
            buffer.seal_chunk(device)?;
            let point = if name.ends_with("FenceSync") {
                Point::Fence(sync)
            } else {
                Point::Wait(sync)
            };
            buffer.list()?.parts.push(Part::Point(point));
            None
        }
        _ => {
            if let Some(clear) = Clear::decode(call, name)? {
                charge!(32);
                buffer.launch(device, Launch::Clear(clear))?;
            } else if let Some(dispatch) = Dispatch::decode(call, name)? {
                charge!(16);
                buffer.launch(device, Launch::Dispatch(dispatch))?;
            } else if let Some(draw) = Draw::decode(call, name)? {
                charge!(32);
                buffer.launch(device, Launch::Draw(draw))?;
            } else if let Some(copy) = texture_copy::Transfer::decode(&guest.resources, call, name)?
            {
                charge!(32);
                buffer.launch(device, Launch::Texture(Box::new(copy)))?;
            } else if let Some(counter) = Counter::decode(call, name)? {
                charge!(counter.command_bytes());
                if let Counter::Samples(address) = counter {
                    let dst = address
                        .map(|at| device.binding(at, 16))
                        .transpose()
                        .map_err(fault)?;
                    buffer.launch(device, Launch::Samples(dst))?;
                } else {
                    counter.record(device, &mut buffer.recording)?;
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
                return buffer.set(call, |context, call| {
                    if name == "nvnCommandBufferSetRenderTargets" {
                        Arc::make_mut(&mut context.graphics).set_targets(&guest.resources, call)?;
                        Ok(true)
                    } else if name == "nvnCommandBufferBindShadingRateImage" {
                        Arc::make_mut(&mut context.graphics)
                            .set_rate_image(&guest.resources, call)?;
                        Ok(true)
                    } else {
                        Arc::make_mut(&mut context.registers).record_owned(
                            &guest.shaders,
                            &guest.resources,
                            call,
                            name,
                        )
                    }
                });
            }
            None
        }
    };
    if let Some(result) = result {
        call.cpu.x[0] = result;
    }
    Ok(true)
}
