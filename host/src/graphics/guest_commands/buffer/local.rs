//! These calls use their original SDK recorder. Control-memory reuse also
//! retires handles in the book; an already submitted list keeps its own Arc.
use super::*;
use crate::graphics::guest_commands::{Recorders, bindings};

impl Buffer {
    fn ordered_barrier(&mut self, barrier: nvn::Barrier) -> Result<(), BootFault> {
        if let Some(recording) = self.recording.as_mut() {
            recording.barrier_scoped(barrier);
        } else {
            self.list()?.parts.push(Part::Barrier(barrier));
        }
        Ok(())
    }

    pub(super) fn set(
        &mut self,
        call: &mut Call<'_>,
        record: impl FnOnce(&mut Context, &Call<'_>) -> Result<bool, BootFault>,
    ) -> Result<bool, BootFault> {
        self.settle_scalars();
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
    recorder: &mut Recorder,
    book: &std::sync::Mutex<Recorders>,
    lists: &crate::graphics::guest_commands::ListMap,
    expected: &Arc<RecorderOwner>,
    call: &mut Call<'_>,
    name: &str,
    scalar: Option<ScalarOperation>,
) -> Result<(), BootFault> {
    if let Some(operation) = scalar {
        return operation.record(recorder.buffer(call.cpu.x[0])?, call);
    }
    let Some(op) = name.strip_prefix("nvnCommandBuffer") else {
        return Err(fault(("unsupported NVN recorder operation", name)));
    };
    // Dispatch directly on the stripped suffix so hot Bind/Draw/Set/Call ops
    // never cascade through 16-byte prefix comparisons or unrelated sub-matches.
    match op {
        "Finalize" | "AddControlMemory" => {
            if lifecycle::local(recorder, book, expected, call, name)? {
                return Ok(());
            }
        }
        "CallCommands" | "CopyCommands" | "EndRecording" => {
            if calls::local(recorder, book, lists, call, name)? {
                return Ok(());
            }
        }
        _ => {}
    }
    let x = call.cpu.x;
    let address = x[0];
    let buffer = recorder.buffer(address)?;
    let result = match op {
        "BindUniformBuffers"
        | "BindStorageBuffers"
        | "BindUniformBuffersDeferred"
        | "BindStorageBuffersDeferred"
        | "BindTextures"
        | "BindImages"
        | "BindSeparateTextures"
        | "BindSeparateSamplers"
        | "PushComputeConstants"
        | "PushGraphicsConstants" => {
            buffer.set(call, |context, call| {
                bindings::Registers::record_local_cow(&mut context.registers, call, op)
            })?;
            None
        }
        "DrawElements"
        | "DrawArrays"
        | "DrawElementsInstanced"
        | "DrawArraysInstanced"
        | "DrawElementsBaseVertex"
        | "DrawElementsIndirect"
        | "DrawArraysIndirect"
        | "DispatchCompute"
        | "DispatchComputeIndirect"
        | "DrawMeshTasks"
        | "DrawMeshTasks3D"
        | "DrawMeshTasksIndirect"
        | "DrawMeshTasks3DIndirect"
        | "ClearColor"
        | "ClearColori"
        | "ClearColorui"
        | "ClearDepthStencil" => {
            if let Some(kind) = launch::record(buffer, call, name)? {
                recorder.counts.note_launch(kind);
            }
            return Ok(());
        }
        "BindBlendState"
        | "BindDepthStencilState"
        | "BindColorState"
        | "BindChannelMaskState"
        | "BindPolygonState"
        | "BindMultisampleState"
        | "BindVertexBuffers"
        | "BindVertexAttribState"
        | "BindVertexStreamState"
        | "SetViewport"
        | "SetViewports"
        | "SetScissors"
        | "SetDepthRange"
        | "SetDepthRanges"
        | "SetDepthBounds"
        | "SetBlendColor"
        | "SetAlphaRef"
        | "SetLineWidth"
        | "SetPointSize"
        | "SetPolygonOffsetClamp"
        | "SetStencilValueMask"
        | "SetStencilMask"
        | "SetStencilRef"
        | "SetRenderEnableConditional"
        | "ShadingRateImagePalette" => {
            buffer.set(call, |context, call| {
                super::super::graphics::Graphics::record_cow(&mut context.graphics, call, op)
            })?;
            None
        }
        "BindTexturesDeferred"
        | "BindImagesDeferred"
        | "BindSeparateTexturesDeferred"
        | "BindSeparateSamplersDeferred" => {
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            buffer.charge(16)?;
            buffer.settle_scalars();
            let list = buffer.list()?;
            Arc::make_mut(&mut list.context.registers).defer_handles(
                call,
                op,
                &mut list.sources,
            )?;
            None
        }
        "Barrier" => {
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            if x[1] as u32 != 0 {
                buffer.ordered_barrier(nvn::Barrier::guest(x[1] as u32))?;
            }
            None
        }
        "SetRecordingMode"
        | "SetComputeOverlapMode"
        | "SetComputeWorkloadPriority"
        | "SetConservativeRasterEnable"
        | "SetConservativeRasterDilate" => {
            settings::record(buffer, call, name)?;
            return Ok(());
        }
        "ResetCounter" | "ReportCounter" => {
            if let Some(counter) = Counter::decode(call, name)? {
                let bytes = counter.command_bytes();
                if !buffer.can_charge(bytes) {
                    return buffer.refill_command(call, bytes);
                }
                buffer.charge(bytes)?;
                match counter {
                    Counter::ResetTimestamp => {}
                    Counter::Samples(address) => {
                        buffer.launch(Launch::Samples(address))?;
                    }
                    Counter::Timestamp { address, top } => {
                        buffer.launch(Launch::Timestamp { address, top })?;
                    }
                }
            }
            None
        }
        "SetTiledCacheAction" | "SetTiledCacheTileSize" => {
            let action = op
                .ends_with("Action")
                .then(|| nvn::Barrier::tiled_cache(x[1] as u32).map_err(fault))
                .transpose()?;
            if !buffer.can_charge(8) {
                return buffer.refill_command(call, 8);
            }
            buffer.charge(8)?;
            if let Some(action) = action {
                buffer.ordered_barrier(action)?;
            }
            None
        }
        "BeginRecording" => {
            if buffer.open.is_some() {
                return Err(fault(("NVN command buffer is already recording", address)));
            }
            call.write(add(address, 4)?, &1u32.to_le_bytes())?;
            buffer.open = Some(Draft::default());
            buffer.next_draw_site = 0;
            buffer.next_compute_site = 0;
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
        "SetCopyRowStride" | "SetCopyImageStride" => {
            let stride =
                u64::try_from(x[1] as i64).map_err(|_| fault("negative NVN texture copy pitch"))?;
            if !buffer.can_charge(16) {
                return buffer.refill_command(call, 16);
            }
            buffer.charge(16)?;
            let strides = &mut buffer.list()?.context.strides;
            if op.ends_with("RowStride") {
                strides.row = Some(stride);
            } else {
                strides.image = Some(stride);
            }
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
        _ => {
            if !buffer.set(call, |context, call| {
                if bindings::owns_op(op) {
                    bindings::Registers::record_local_cow(&mut context.registers, call, op)
                } else {
                    super::super::graphics::Graphics::record_cow(&mut context.graphics, call, op)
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
