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

/// Compile-time classified local recorder operation avoiding runtime prefix
/// stripping and cascaded string matches on hot Bind/Draw/Graphics/Call ops.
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
    book: &std::sync::Mutex<Recorders>,
    lists: &crate::graphics::guest_commands::ListMap,
    expected: &Arc<RecorderOwner>,
    call: &mut Call<'_>,
    name: &str,
    scalar: Option<ScalarOperation>,
    local_op: LocalOp,
) -> Result<(), BootFault> {
    if let Some(operation) = scalar {
        return operation.record(recorder.buffer(call.cpu.x[0])?, call);
    }
    match local_op {
        LocalOp::RegisterLocal => {
            let op = &name["nvnCommandBuffer".len()..];
            let buffer = recorder.buffer(call.cpu.x[0])?;
            buffer.set(call, |context, call| {
                bindings::Registers::record_local_cow(&mut context.registers, call, op)
            })?;
            return Ok(());
        }
        LocalOp::GraphicsLocal => {
            let op = &name["nvnCommandBuffer".len()..];
            let buffer = recorder.buffer(call.cpu.x[0])?;
            buffer.set(call, |context, call| {
                super::super::graphics::Graphics::record_cow(&mut context.graphics, call, op)
            })?;
            return Ok(());
        }
        LocalOp::Draw => {
            let buffer = recorder.buffer(call.cpu.x[0])?;
            if let Some(kind) = launch::record_kind(buffer, call, name, launch::Kind::Draw)? {
                recorder.counts.note_launch(kind);
            }
            return Ok(());
        }
        LocalOp::Dispatch => {
            let buffer = recorder.buffer(call.cpu.x[0])?;
            if let Some(kind) = launch::record_kind(buffer, call, name, launch::Kind::Dispatch)? {
                recorder.counts.note_launch(kind);
            }
            return Ok(());
        }
        LocalOp::Clear => {
            let buffer = recorder.buffer(call.cpu.x[0])?;
            if let Some(kind) = launch::record_kind(buffer, call, name, launch::Kind::Clear)? {
                recorder.counts.note_launch(kind);
            }
            return Ok(());
        }
        LocalOp::CallOrCopy | LocalOp::EndRecording => {
            if calls::local(recorder, book, lists, call, name)? {
                return Ok(());
            }
        }
        LocalOp::Lifecycle => {
            if lifecycle::local(recorder, book, expected, call, name)? {
                return Ok(());
            }
        }
        LocalOp::DeferHandles => {
            let op = &name["nvnCommandBuffer".len()..];
            let buffer = recorder.buffer(call.cpu.x[0])?;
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
            return Ok(());
        }
        LocalOp::Barrier => {
            let x = call.cpu.x;
            let buffer = recorder.buffer(x[0])?;
            if !buffer.can_charge(32) {
                return buffer.refill_command(call, 32);
            }
            buffer.charge(32)?;
            if x[1] as u32 != 0 {
                buffer.ordered_barrier(nvn::Barrier::guest(x[1] as u32))?;
            }
            return Ok(());
        }
        LocalOp::BeginRecording => {
            let address = call.cpu.x[0];
            let buffer = recorder.buffer(address)?;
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
            return Ok(());
        }
        LocalOp::Other => {}
    }
    let Some(op) = name.strip_prefix("nvnCommandBuffer") else {
        return Err(fault(("unsupported NVN recorder operation", name)));
    };
    let x = call.cpu.x;
    let address = x[0];
    let buffer = recorder.buffer(address)?;
    let result = match op {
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
