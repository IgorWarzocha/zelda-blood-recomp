use super::{
    BootFault, Call, DeviceRef, GuestDevice, List, Point, add, bindings::Registers, clear::Clear,
    compute::Dispatch, draw_args::Draw, fault, handles, requirements::Requirements,
    transfer::Transfer,
};
use std::sync::Arc;

const COMMAND_MIN: u64 = 512;
const CONTROL_MIN: u64 = 256;
const CONTROL_RECORDING: u64 = 64;

pub(super) struct Buffer {
    device: DeviceRef,
    callback: u64,
    callback_data: u64,
    command_callback: bool,
    control_callback: bool,
    command_size: u64,
    command_used: u64,
    control_base: u64,
    control_size: u64,
    control_used: u64,
    open: Option<Draft>,
    recording: Option<nvn::Recording>,
}

#[derive(Default)]
struct Draft {
    parts: Vec<DraftPart>,
    command_bytes: u64,
    registers: Registers,
    graphics: super::graphics::Graphics,
    requirements: Requirements,
}

enum DraftPart {
    Native(nvn::Program),
    Call(Arc<List>),
    Point(Point),
}

impl Draft {
    fn finish(self, device: DeviceRef, control: Option<u64>) -> List {
        let mut list = List {
            device,
            requirements: self.requirements,
            programs: Vec::new(),
            points: Vec::new(),
            command_bytes: self.command_bytes,
            bindings: self.registers.patch,
            graphics: self.graphics,
            control,
        };
        for part in self.parts {
            match part {
                DraftPart::Native(program) => list.programs.push(program),
                DraftPart::Call(child) => list.append(&child),
                DraftPart::Point(point) => list.points.push((list.programs.len(), point)),
            }
        }
        list
    }
}

impl Buffer {
    fn new(device: DeviceRef) -> Self {
        Self {
            device,
            callback: 0,
            callback_data: 0,
            command_callback: true,
            control_callback: true,
            command_size: 0,
            command_used: 0,
            control_base: 0,
            control_size: 0,
            control_used: 0,
            open: None,
            recording: None,
        }
    }

    fn list(&mut self) -> Result<&mut Draft, BootFault> {
        self.open
            .as_mut()
            .ok_or_else(|| fault("NVN command buffer is not recording"))
    }

    fn charge(&mut self, bytes: u64) -> Result<(), BootFault> {
        let used = add(self.command_used, bytes)?;
        let list = self.list()?;
        list.command_bytes = add(list.command_bytes, bytes)?;
        self.command_used = used;
        Ok(())
    }

    fn seal_chunk(&mut self, device: &nvn::Device) -> Result<(), BootFault> {
        if let Some(recording) = self.recording.take() {
            let part = device.finish(recording).map_err(fault)?;
            self.list()?.parts.push(DraftPart::Native(part));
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

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    let state = &mut guest.commands;
    let device = &mut guest.device;
    let x = call.cpu.x;
    let address = x[0];
    if name == "nvnCommandBufferInitialize" {
        if state.buffers.contains_key(&address) {
            return Err(fault(("NVN command buffer already initialized", address)));
        }
        let owner = guest.device_abi.reference(x[1])?;
        let mut bytes = [0; 0xa0];
        bytes[..4].copy_from_slice(b"CMDB");
        bytes[0x20..0x28].copy_from_slice(&u64::MAX.to_le_bytes());
        bytes[0x40..0x48].copy_from_slice(&x[1].to_le_bytes());
        call.write(address, &bytes)?;
        state.buffers.insert(address, Buffer::new(owner));
        call.cpu.x[0] = 1;
        return Ok(true);
    }
    let called = match name {
        "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => {
            Some(handles(state, call)?)
        }
        _ => None,
    };
    let buffer = state
        .buffers
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN command buffer", address)))?;
    let result = match name {
        "nvnCommandBufferFinalize" => {
            if buffer.open.is_some() {
                return Err(fault(("finalizing an open NVN command buffer", address)));
            }
            call.write(address, &[0; 4])?;
            state.buffers.remove(&address);
            None
        }
        "nvnCommandBufferSetMemoryCallback" => {
            call.write(add(address, 0x30)?, &x[1].to_le_bytes())?;
            buffer.callback = x[1];
            None
        }
        "nvnCommandBufferSetMemoryCallbackData" => {
            call.write(add(address, 0x38)?, &x[1].to_le_bytes())?;
            buffer.callback_data = x[1];
            None
        }
        "nvnCommandBufferGetMemoryCallback" => Some(buffer.callback),
        "nvnCommandBufferGetMemoryCallbackData" => Some(buffer.callback_data),
        "nvnCommandBufferSetCommandMemoryCallbackEnabled" => {
            buffer.command_callback = x[1] as u8 != 0;
            None
        }
        "nvnCommandBufferSetControlMemoryCallbackEnabled" => {
            buffer.control_callback = x[1] as u8 != 0;
            None
        }
        "nvnCommandBufferAddCommandMemory" => {
            if x[1] != 0 {
                guest.resources.pool_range(x[1], x[2], x[3])?;
            }
            buffer.command_size = x[3];
            buffer.command_used = 0;
            None
        }
        "nvnCommandBufferAddControlMemory" => {
            let end = add(x[1], x[2])?;
            // The guest owns handle lifetime through its control storage. A
            // compiled caller retains the child program after the handle dies.
            let keys: Vec<_> = state
                .control_owners
                .range(x[1]..end)
                .map(|(&key, _)| key)
                .collect();
            for key in keys {
                for handle in state.control_owners.remove(&key).unwrap() {
                    state.lists.remove(&handle);
                }
            }
            buffer.control_base = x[1];
            buffer.control_size = x[2];
            buffer.control_used = 0;
            None
        }
        "nvnCommandBufferGetCommandMemorySize" => Some(buffer.command_size),
        "nvnCommandBufferGetCommandMemoryUsed" => {
            Some(buffer.command_used.min(buffer.command_size))
        }
        "nvnCommandBufferGetCommandMemoryFree" => {
            Some(buffer.command_size.saturating_sub(buffer.command_used))
        }
        "nvnCommandBufferGetControlMemorySize" => Some(buffer.control_size),
        "nvnCommandBufferGetControlMemoryUsed" => {
            Some(buffer.control_used.min(buffer.control_size))
        }
        "nvnCommandBufferGetControlMemoryFree" => {
            Some(buffer.control_size.saturating_sub(buffer.control_used))
        }
        "nvnCommandBufferIsRecording" => Some(u64::from(buffer.open.is_some())),
        "nvnCommandBufferBeginRecording" => {
            if buffer.open.is_some() {
                return Err(fault(("NVN command buffer is already recording", address)));
            }
            call.write(add(address, 4)?, &1u32.to_le_bytes())?;
            buffer.open = Some(Draft::default());
            if buffer.command_size == 0 && buffer.command_callback && buffer.callback != 0 {
                call.defer_callback(buffer.callback, buffer.callback_args(address, false))?;
            }
            None
        }
        "nvnCommandBufferEndRecording" => {
            buffer.list()?;
            if buffer.control_size == 0 && buffer.control_callback && buffer.callback != 0 {
                call.defer_retry(buffer.callback, buffer.callback_args(address, true))?;
                return Ok(true);
            }
            buffer.seal_chunk(device)?;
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
            call.write(add(address, 4)?, &0u32.to_le_bytes())?;
            state.next_handle = id;
            if let Some(owner) = owner {
                state.control_owners.entry(owner).or_default().insert(id);
            }
            buffer.control_used = used;
            state.lists.insert(
                id,
                Arc::new(
                    buffer
                        .open
                        .take()
                        .unwrap()
                        .finish(buffer.device.clone(), owner),
                ),
            );
            Some(id)
        }
        "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => {
            buffer.list()?;
            if let Some(called) = called.filter(|lists| !lists.is_empty()) {
                buffer.seal_chunk(device)?;
                for list in called {
                    if !buffer.device.same_device(&list.device) {
                        return Err(fault("NVN called command list belongs to another device"));
                    }
                    if name == "nvnCommandBufferCopyCommands" {
                        buffer.charge(list.command_bytes)?;
                    }
                    let draft = buffer.list()?;
                    draft.requirements.include(&list.requirements)?;
                    draft.registers.merge(&list.bindings);
                    draft.graphics.merge(&list.graphics);
                    draft.parts.push(DraftPart::Call(list));
                }
            }
            None
        }
        "nvnCommandBufferFenceSync" | "nvnCommandBufferWaitSync" => {
            let sync = state
                .syncs
                .get(&x[1])
                .cloned()
                .ok_or_else(|| fault(("invalid NVN sync", x[1])))?;
            if name.ends_with("FenceSync") {
                super::queue::fence_parameters(x[2], x[3])?;
            }
            buffer.charge(16)?;
            buffer.seal_chunk(device)?;
            let point = if name.ends_with("FenceSync") {
                Point::Fence(sync)
            } else {
                Point::Wait(sync)
            };
            buffer.list()?.parts.push(DraftPart::Point(point));
            None
        }
        _ => {
            if let Some(clear) = Clear::decode(call, name)? {
                let modes = buffer.device.modes()?;
                buffer.charge(32)?;
                buffer.list()?.requirements.modes(modes)?;
                let recording = buffer
                    .recording
                    .get_or_insert_with(|| device.begin_recording());
                clear.record(
                    &buffer.open.as_ref().unwrap().graphics,
                    modes,
                    device,
                    recording,
                )?;
            } else if let Some(dispatch) = Dispatch::decode(call, name)? {
                buffer.charge(16)?;
                let draft = buffer.open.as_mut().unwrap();
                let recording = buffer
                    .recording
                    .get_or_insert_with(|| device.begin_recording());
                dispatch.encode(
                    &draft.registers,
                    &mut guest.shaders,
                    &guest.resources,
                    device,
                    recording,
                    &mut draft.requirements,
                )?;
            } else if let Some(draw) = Draw::decode(call, name)? {
                let modes = buffer.device.modes()?;
                buffer.charge(32)?;
                let draft = buffer.open.as_mut().unwrap();
                draft.requirements.modes(modes)?;
                let recording = buffer
                    .recording
                    .get_or_insert_with(|| device.begin_recording());
                state.render.record(
                    draw,
                    &draft.graphics,
                    &draft.registers,
                    modes,
                    &mut guest.shaders,
                    &guest.resources,
                    device,
                    recording,
                    &mut draft.requirements,
                )?;
            } else if let Some(transfer) = Transfer::decode(call, name)? {
                buffer.charge(32)?;
                let recording = buffer
                    .recording
                    .get_or_insert_with(|| device.begin_recording());
                device
                    .record(recording, |record| transfer.encode(record))
                    .map_err(fault)?;
            } else if buffer.list()?.registers.record(
                &guest.shaders,
                &guest.resources,
                call,
                name,
            )? {
                buffer.charge(16)?;
            } else if buffer
                .list()?
                .graphics
                .record(&guest.resources, call, name)?
            {
                buffer.charge(16)?;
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
