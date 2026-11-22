//! CPU arguments consumed by recorder calls, before taking their state owner.
use super::*;

pub(super) fn prepare(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    // These registered families consume register scalars or GPU operands only.
    if name.starts_with("nvnCommandBufferDraw") || name.starts_with("nvnCommandBufferDispatch") {
        return Ok(());
    }
    let x = &cpu.x;
    let mut reads = [(0, 0); 5];
    let mut writes = [(0, 0); 2];
    let (nr, nw) = match name {
        "nvnCommandBufferUpdateUniformBuffer" => {
            reads[0] = (x[5], if x[4] <= 16 << 20 { x[4] } else { 0 });
            (1, 0)
        }
        "nvnCommandBufferBindUniformBuffers"
        | "nvnCommandBufferBindUniformBuffersDeferred"
        | "nvnCommandBufferBindStorageBuffers"
        | "nvnCommandBufferBindStorageBuffersDeferred" => {
            let limit = if name.contains("Uniform") { 18 } else { 16 };
            reads[0] = (x[4], slots_bytes(x[2], x[3], limit, 16));
            (1, 0)
        }
        "nvnCommandBufferBindTextures"
        | "nvnCommandBufferBindSeparateTextures"
        | "nvnCommandBufferBindSeparateSamplers"
        | "nvnCommandBufferBindImages" => {
            let limit = if name.ends_with("Images") { 32 } else { 128 };
            reads[0] = (x[4], slots_bytes(x[2], x[3], limit, 8));
            (1, 0)
        }
        "nvnCommandBufferPushComputeConstants" | "nvnCommandBufferPushGraphicsConstants" => {
            reads[0] = (x[4], slots_bytes(x[2], x[3], 256, 1));
            (1, 0)
        }
        "nvnCommandBufferBindVertexAttribState" | "nvnCommandBufferBindVertexStreamState" => {
            reads[0] = (
                x[2],
                array_bytes(x[1], 16, if name.ends_with("AttribState") { 4 } else { 8 }),
            );
            (1, 0)
        }
        "nvnCommandBufferBindVertexBuffers" => {
            reads[0] = (x[3], slots_bytes(x[1], x[2], 16, 16));
            (1, 0)
        }
        "nvnCommandBufferSetViewports" | "nvnCommandBufferSetScissors" => {
            reads[0] = (x[3], if x[1] == 0 && x[2] == 1 { 16 } else { 0 });
            (1, 0)
        }
        "nvnCommandBufferSetDepthRanges" => {
            reads[0] = (x[3], if x[1] == 0 && x[2] == 1 { 8 } else { 0 });
            (1, 0)
        }
        "nvnCommandBufferShadingRateImagePalette" => {
            reads[0] = (x[3], array_bytes(x[2], 16, 4));
            (1, 0)
        }
        "nvnCommandBufferBindBlendState" | "nvnCommandBufferBindDepthStencilState" => {
            reads[0] = (x[1], 8);
            (1, 0)
        }
        "nvnCommandBufferBindColorState"
        | "nvnCommandBufferBindChannelMaskState"
        | "nvnCommandBufferBindPolygonState" => {
            reads[0] = (x[1], 4);
            (1, 0)
        }
        "nvnCommandBufferBindMultisampleState" => {
            reads[0] = (x[1], 10);
            (1, 0)
        }
        "nvnCommandBufferSetBlendColor" => {
            reads[0] = (x[1], 16);
            (1, 0)
        }
        "nvnCommandBufferClearColor"
        | "nvnCommandBufferClearColori"
        | "nvnCommandBufferClearColorui" => {
            reads[0] = (x[2], 16);
            (1, 0)
        }
        "nvnCommandBufferClearTexture"
        | "nvnCommandBufferClearTexturei"
        | "nvnCommandBufferClearTextureui" => {
            reads[..3].copy_from_slice(&[(x[2], 16), (x[3], 24), (x[4], 16)]);
            (3, 0)
        }
        "nvnCommandBufferCopyBufferToTexture" => {
            reads[..2].copy_from_slice(&[(x[3], 16), (x[4], 24)]);
            (2, 0)
        }
        "nvnCommandBufferCopyTextureToBuffer" => {
            reads[..2].copy_from_slice(&[(x[2], 16), (x[3], 24)]);
            (2, 0)
        }
        "nvnCommandBufferCopyTextureToTexture" => {
            reads[..4].copy_from_slice(&[(x[2], 16), (x[3], 24), (x[5], 16), (x[6], 24)]);
            (4, 0)
        }
        "nvnCommandBufferSetRenderTargets" => return targets(cpu),
        "nvnCommandBufferBindShadingRateImage" => {
            reads[0] = (x[2], 16);
            (1, 0)
        }
        "nvnCommandBufferCallCommands" | "nvnCommandBufferCopyCommands" => {
            reads[0] = (x[2], array_bytes(x[1], 65536, 8));
            (1, 0)
        }
        "nvnCommandBufferFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnCommandBufferBeginRecording" | "nvnCommandBufferEndRecording" => {
            writes[0] = (x[0].saturating_add(4), 4);
            (0, 1)
        }
        "nvnCommandBufferSetRecordingMode" => {
            writes[0] = (x[0].saturating_add(0x18), 4);
            (0, 1)
        }
        "nvnCommandBufferSetMemoryCallback" => {
            writes[0] = (x[0].saturating_add(0x30), 8);
            (0, 1)
        }
        "nvnCommandBufferSetMemoryCallbackData" => {
            writes[0] = (x[0].saturating_add(0x38), 8);
            (0, 1)
        }
        _ => return Ok(()),
    };
    admit_cpu_access(cpu, &reads[..nr], &writes[..nw])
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
    let (Ok(addresses), Ok(views)) = (read(addresses, bytes as usize), read(views, bytes as usize))
    else {
        return Ok(());
    };
    let mut ranges = [(0, 0); 8];
    for ((address, view), range) in addresses
        .chunks_exact(8)
        .zip(views.chunks_exact(8))
        .zip(&mut ranges)
    {
        if u64::from_le_bytes(address.try_into().unwrap()) != 0 {
            *range = (u64::from_le_bytes(view.try_into().unwrap()), 16);
        }
    }
    admit_cpu_ranges(cpu, &ranges)
}
