//! CPU arguments consumed by recorder calls, before taking their state owner.
//! ClearColor first validates its recorder and slot in recording::invoke.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum RecorderInput {
    None,
    UpdateUniformBuffer,
    BindBuffers { limit: usize },
    BindDescriptors { limit: usize },
    PushConstants,
    BindVertexState { stride: u64 },
    BindVertexBuffers,
    SetViewportsOrScissors,
    SetDepthRanges,
    ShadingRateImagePalette,
    ReadArg1(u64),
    ClearTexture,
    CopyBufferToTexture,
    CopyTextureToBuffer,
    CopyTextureToTexture,
    SetRenderTargets,
    BindShadingRateImage,
    CallOrCopyCommands,
    WriteObjectOffset { offset: u64, len: u64 },
}

pub(in crate::graphics::native_backend) const fn classify(name: &str) -> RecorderInput {
    use RecorderInput as R;
    match name.as_bytes() {
        b"nvnCommandBufferUpdateUniformBuffer" => R::UpdateUniformBuffer,
        b"nvnCommandBufferBindUniformBuffers" | b"nvnCommandBufferBindUniformBuffersDeferred" => {
            R::BindBuffers { limit: 18 }
        }
        b"nvnCommandBufferBindStorageBuffers" | b"nvnCommandBufferBindStorageBuffersDeferred" => {
            R::BindBuffers { limit: 16 }
        }
        b"nvnCommandBufferBindTextures"
        | b"nvnCommandBufferBindSeparateTextures"
        | b"nvnCommandBufferBindSeparateSamplers" => R::BindDescriptors { limit: 128 },
        b"nvnCommandBufferBindImages" => R::BindDescriptors { limit: 32 },
        b"nvnCommandBufferPushComputeConstants" | b"nvnCommandBufferPushGraphicsConstants" => {
            R::PushConstants
        }
        b"nvnCommandBufferBindVertexAttribState" => R::BindVertexState { stride: 4 },
        b"nvnCommandBufferBindVertexStreamState" => R::BindVertexState { stride: 8 },
        b"nvnCommandBufferBindVertexBuffers" => R::BindVertexBuffers,
        b"nvnCommandBufferSetViewports" | b"nvnCommandBufferSetScissors" => {
            R::SetViewportsOrScissors
        }
        b"nvnCommandBufferSetDepthRanges" => R::SetDepthRanges,
        b"nvnCommandBufferShadingRateImagePalette" => R::ShadingRateImagePalette,
        b"nvnCommandBufferBindBlendState" | b"nvnCommandBufferBindDepthStencilState" => {
            R::ReadArg1(8)
        }
        b"nvnCommandBufferBindColorState"
        | b"nvnCommandBufferBindChannelMaskState"
        | b"nvnCommandBufferBindPolygonState" => R::ReadArg1(4),
        b"nvnCommandBufferBindMultisampleState" => R::ReadArg1(10),
        b"nvnCommandBufferSetBlendColor" => R::ReadArg1(16),
        b"nvnCommandBufferClearTexture"
        | b"nvnCommandBufferClearTexturei"
        | b"nvnCommandBufferClearTextureui" => R::ClearTexture,
        b"nvnCommandBufferCopyBufferToTexture" => R::CopyBufferToTexture,
        b"nvnCommandBufferCopyTextureToBuffer" => R::CopyTextureToBuffer,
        b"nvnCommandBufferCopyTextureToTexture" => R::CopyTextureToTexture,
        b"nvnCommandBufferSetRenderTargets" => R::SetRenderTargets,
        b"nvnCommandBufferBindShadingRateImage" => R::BindShadingRateImage,
        b"nvnCommandBufferCallCommands" | b"nvnCommandBufferCopyCommands" => R::CallOrCopyCommands,
        b"nvnCommandBufferFinalize" => R::WriteObjectOffset { offset: 0, len: 4 },
        b"nvnCommandBufferBeginRecording" | b"nvnCommandBufferEndRecording" => {
            R::WriteObjectOffset { offset: 4, len: 4 }
        }
        b"nvnCommandBufferSetRecordingMode" => R::WriteObjectOffset {
            offset: 0x18,
            len: 4,
        },
        b"nvnCommandBufferSetMemoryCallback" => R::WriteObjectOffset {
            offset: 0x30,
            len: 8,
        },
        b"nvnCommandBufferSetMemoryCallbackData" => R::WriteObjectOffset {
            offset: 0x38,
            len: 8,
        },
        _ => R::None,
    }
}

#[inline]
pub(super) fn prepare(cpu: &mut cpu::Cpu, kind: RecorderInput) -> Result<(), BootFault> {
    use RecorderInput as R;
    let x = &cpu.x;
    match kind {
        R::None => Ok(()),
        R::UpdateUniformBuffer => {
            admit_cpu_1(cpu, x[5], if x[4] <= 16 << 20 { x[4] } else { 0 }, false)
        }
        R::BindBuffers { limit } => {
            admit_cpu_1(cpu, x[4], slots_bytes(x[2], x[3], limit, 16), false)
        }
        R::BindDescriptors { limit } => {
            admit_cpu_1(cpu, x[4], slots_bytes(x[2], x[3], limit, 8), false)
        }
        R::PushConstants => admit_cpu_1(cpu, x[4], slots_bytes(x[2], x[3], 256, 1), false),
        R::BindVertexState { stride } => {
            admit_cpu_1(cpu, x[2], array_bytes(x[1], 16, stride), false)
        }
        R::BindVertexBuffers => admit_cpu_1(cpu, x[3], slots_bytes(x[1], x[2], 16, 16), false),
        R::SetViewportsOrScissors => admit_cpu_1(
            cpu,
            x[3],
            if x[1] == 0 && x[2] == 1 { 16 } else { 0 },
            false,
        ),
        R::SetDepthRanges => {
            admit_cpu_1(cpu, x[3], if x[1] == 0 && x[2] == 1 { 8 } else { 0 }, false)
        }
        R::ShadingRateImagePalette => admit_cpu_1(cpu, x[3], array_bytes(x[2], 16, 4), false),
        R::ReadArg1(bytes) => admit_cpu_1(cpu, x[1], bytes, false),
        R::CopyBufferToTexture => admit_cpu_2_reads(cpu, (x[3], 16), (x[4], 24)),
        R::CopyTextureToBuffer => admit_cpu_2_reads(cpu, (x[2], 16), (x[3], 24)),
        R::ClearTexture => admit_cpu_access(cpu, &[(x[2], 16), (x[3], 24), (x[4], 16)], &[]),
        R::CopyTextureToTexture => {
            admit_cpu_access(cpu, &[(x[2], 16), (x[3], 24), (x[5], 16), (x[6], 24)], &[])
        }
        R::SetRenderTargets => targets(cpu),
        R::BindShadingRateImage => admit_cpu_1(cpu, x[2], 16, false),
        R::CallOrCopyCommands => admit_cpu_1(cpu, x[2], array_bytes(x[1], 65536, 8), false),
        R::WriteObjectOffset { offset, len } => {
            admit_cpu_1(cpu, x[0].saturating_add(offset), len, true)
        }
    }
}

fn targets(cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let [_, count, addresses, views, depth, depth_view] = cpu.x[..6].try_into().unwrap();
    let bytes = array_bytes(count, 8, 8);
    admit_cpu_ranges(
        cpu,
        &[
            (addresses, bytes),
            (views, bytes),
            (depth_view, if depth != 0 { 16 } else { 0 }),
        ],
    )?;
    if bytes == 0 || addresses == 0 || views == 0 {
        return Ok(());
    }
    let len = bytes as usize;
    let mut addr_buf = [0u8; 64];
    let mut view_buf = [0u8; 64];
    if active::read_guest(addresses, &mut addr_buf[..len]).is_err()
        || active::read_guest(views, &mut view_buf[..len]).is_err()
    {
        return Ok(());
    }
    let mut ranges = [(0, 0); 8];
    let mut count_ranges = 0usize;
    for (address, view) in addr_buf[..len]
        .chunks_exact(8)
        .zip(view_buf[..len].chunks_exact(8))
    {
        if u64::from_le_bytes(address.try_into().unwrap()) != 0 {
            ranges[count_ranges] = (u64::from_le_bytes(view.try_into().unwrap()), 16);
            count_ranges += 1;
        }
    }
    admit_cpu_ranges(cpu, &ranges[..count_ranges])
}
