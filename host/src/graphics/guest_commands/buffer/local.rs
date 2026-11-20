//! These calls need only the SDK recorder book. In particular control-memory
//! reuse retires handles here; an already submitted list keeps its own Arc.
use super::*;
use crate::graphics::guest_commands::{Recorders, bindings};

impl Buffer {
    fn ordered_barrier(&mut self) -> Result<(), BootFault> {
        if let Some(recording) = self.recording.as_mut() {
            recording.barrier();
        } else {
            self.list()?.parts.push(Part::Barrier);
        }
        Ok(())
    }

    pub(super) fn set(
        &mut self,
        call: &mut Call<'_>,
        record: impl FnOnce(&mut Context, &Call<'_>) -> Result<bool, BootFault>,
    ) -> Result<bool, BootFault> {
        if !self.can_charge(16) {
            if !record(&mut self.list()?.context.clone(), call)? {
                return Ok(false);
            }
            self.refill_command(call, 16)?;
        } else {
            if !record(&mut self.list()?.context, call)? {
                return Ok(false);
            }
            self.charge(16)?;
        }
        Ok(true)
    }
}

pub(in crate::graphics) fn record_local(
    state: &mut Recorders,
    call: &mut Call<'_>,
    name: &str,
) -> Result<(), BootFault> {
    if name == "nvnDeviceFinalizeCommandHandle" {
        return state.finalize_handle(call.cpu.x[1]);
    }
    let x = call.cpu.x;
    let address = x[0];
    let buffer = state
        .buffers
        .get_mut(&address)
        .ok_or_else(|| fault(("invalid NVN command buffer", address)))?;
    let result = match name {
        "nvnCommandBufferBindTexturesDeferred"
        | "nvnCommandBufferBindImagesDeferred"
        | "nvnCommandBufferBindSeparateTexturesDeferred"
        | "nvnCommandBufferBindSeparateSamplersDeferred" => {
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            buffer.charge(16)?;
            let list = buffer.list()?;
            Arc::make_mut(&mut list.context.registers).defer_handles(
                call,
                name,
                &mut list.sources,
            )?;
            None
        }
        "nvnCommandBufferBarrier" => {
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            if x[1] as u32 != 0 {
                buffer.ordered_barrier()?;
            }
            None
        }
        "nvnCommandBufferSetTiledCacheAction" | "nvnCommandBufferSetTiledCacheTileSize" => {
            let flush = if name.ends_with("Action") {
                match x[1] as u32 {
                    // Vulkan controls tile allocation and render-target binning.
                    1 | 5 | 6 => false,
                    2..=4 => true,
                    action => return Err(fault(("invalid NVN tiled-cache action", action))),
                }
            } else {
                false
            };
            if !buffer.can_charge(8) {
                return buffer.refill_command(call, 8);
            }
            buffer.charge(8)?;
            if flush {
                buffer.ordered_barrier()?;
            }
            None
        }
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
        "nvnCommandBufferSetCopyRowStride" | "nvnCommandBufferSetCopyImageStride" => {
            let stride =
                u64::try_from(x[1] as i64).map_err(|_| fault("negative NVN texture copy pitch"))?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            buffer.charge(16)?;
            let strides = &mut buffer.list()?.context.strides;
            if name.ends_with("RowStride") {
                strides.row = Some(stride);
            } else {
                strides.image = Some(stride);
            }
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
        "nvnCommandBufferGetCommandMemoryUsed" => Some(buffer.command_used),
        "nvnCommandBufferGetCommandMemoryFree" => Some(buffer.command_free()),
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
            let engine = buffer.engine;
            buffer
                .list()?
                .parts
                .push(Part::Point(Point::Engine(engine)));
            if buffer.command_size == 0 && buffer.command_callback && buffer.callback != 0 {
                call.defer_callback(buffer.callback, buffer.callback_args(address, false))?;
            }
            None
        }

        _ => {
            if !buffer.set(call, |context, call| {
                if bindings::owns(name) {
                    Arc::make_mut(&mut context.registers).record_local(call, name)
                } else {
                    Arc::make_mut(&mut context.graphics).record(call, name)
                }
            })? {
                return Err(fault(("unsupported NVN recorder operation", name)));
            }
            None
        }
    };
    if let Some(value) = result {
        call.cpu.x[0] = value;
    }
    Ok(())
}
