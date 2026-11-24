//! NVN CPU object and data operands, resolved before acquiring their owners.
use super::*;

pub(super) fn prepare(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    if name.ends_with("SetDebugLabel") {
        return Ok(());
    }
    let x = &cpu.x;
    let mut reads = [(0, 0); 6];
    let mut writes = [(0, 0); 6];
    let (nr, nw) = match name {
        "nvnQueueSubmitCommands" => {
            reads[0] = (x[2], array_bytes(x[1], 65536, 8));
            (1, 0)
        }
        "nvnDeviceInitialize" => {
            reads[0] = (x[1], 4);
            writes[0] = (x[0], 32);
            (1, 1)
        }
        "nvnDeviceFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnDeviceSetWindowOriginMode"
        | "nvnDeviceSetDepthMode"
        | "nvnDeviceInstallDebugCallback" => {
            writes[0] = (x[0], 32);
            (0, 1)
        }
        "nvnDeviceGetInteger" => {
            writes[0] = (x[2], 4);
            (0, 1)
        }
        "nvnMemoryPoolInitialize" => {
            reads[0] = (x[1], 32);
            writes[0] = (x[0], 56);
            (1, 1)
        }
        "nvnMemoryPoolFinalize" => {
            reads[0] = (x[0], 56);
            writes[0] = (x[0], 56);
            (1, 1)
        }
        "nvnMemoryPoolMapVirtual" => {
            reads[0] = (x[2], array_bytes(x[1], i32::MAX as usize, 40));
            (1, 0)
        }
        "nvnMemoryPoolGetBufferAddress" => {
            reads[0] = (x[0].saturating_add(8), 8);
            (1, 0)
        }
        "nvnMemoryPoolGetSize" => {
            reads[0] = (x[0].saturating_add(16), 8);
            (1, 0)
        }
        "nvnMemoryPoolGetFlags" => {
            reads[0] = (x[0].saturating_add(4), 4);
            (1, 0)
        }
        "nvnBufferInitialize" => {
            reads[0] = (x[1], 32);
            writes[0] = (x[0], 32);
            (1, 1)
        }
        "nvnBufferFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnTextureInitialize" => {
            reads[0] = (x[1], 88);
            writes[0] = (x[0], 128);
            (1, 1)
        }
        "nvnTextureFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnTextureGetSwizzle" => {
            for i in 1..=4 {
                writes[i - 1] = (x[i], 4);
            }
            (0, 4)
        }
        "nvnTextureGetMemoryPool" => {
            reads[0] = (x[0].saturating_add(104), 8);
            (1, 0)
        }
        "nvnTextureReadTexels"
        | "nvnTextureReadTexelsStrided"
        | "nvnTextureWriteTexels"
        | "nvnTextureWriteTexelsStrided"
        | "nvnTextureFlushTexels"
        | "nvnTextureInvalidateTexels" => {
            // The texel owner admits the exact strided data rows after decoding this region.
            reads[..2].copy_from_slice(&[(x[1], 16), (x[2], 24)]);
            (2, 0)
        }
        "nvnTexturePoolInitialize"
        | "nvnSamplerPoolInitialize"
        | "nvnTexturePoolFinalize"
        | "nvnSamplerPoolFinalize" => {
            writes[0] = (x[0], 24);
            (0, 1)
        }
        "nvnTexturePoolGetMemoryPool" | "nvnSamplerPoolGetMemoryPool" => {
            reads[0] = (x[0], 8);
            (1, 0)
        }
        "nvnTexturePoolGetMemoryOffset" | "nvnSamplerPoolGetMemoryOffset" => {
            reads[0] = (x[0].saturating_add(8), 8);
            (1, 0)
        }
        "nvnTexturePoolGetSize" | "nvnSamplerPoolGetSize" => {
            reads[0] = (x[0].saturating_add(16), 4);
            (1, 0)
        }
        "nvnTexturePoolRegisterTexture" | "nvnTexturePoolRegisterImage" => {
            reads[0] = (x[3], 16);
            (1, 0)
        }
        "nvnSamplerPoolRegisterSampler" => {
            reads[0] = (x[2], 48);
            (1, 0)
        }
        "nvnSamplerPoolRegisterSamplerBuilder" => {
            reads[0] = (x[2], 52);
            (1, 0)
        }
        "nvnSamplerInitialize" => {
            reads[0] = (x[1], 52);
            writes[0] = (x[0], 48);
            (1, 1)
        }
        "nvnSamplerFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnCommandBufferInitialize" => {
            writes[0] = (x[0], 0xa0);
            (0, 1)
        }
        "nvnQueueInitialize" => {
            reads[0] = (x[1], 16);
            writes[0] = (x[0], 40);
            (1, 1)
        }
        "nvnQueueFinalize" | "nvnSyncFinalize" | "nvnEventFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnSyncInitialize" => {
            writes[0] = (x[0], 16);
            (0, 1)
        }
        "nvnEventInitialize" => {
            reads[0] = (x[1], 16);
            writes[0] = (x[0], 16);
            (1, 1)
        }
        "nvnEventBuilderGetStorage" => {
            reads[0] = (x[0], 16);
            writes[0] = (x[1], 8);
            writes[1] = (x[2], 8);
            (1, 2)
        }
        "nvnWindowInitialize" => {
            reads[0] = (x[1], 64);
            writes[0] = (x[0], 4);
            (1, 1)
        }
        "nvnWindowFinalize" => {
            writes[0] = (x[0], 4);
            (0, 1)
        }
        "nvnWindowGetCrop" => {
            writes[0] = (x[1], 16);
            (0, 1)
        }
        "nvnWindowAcquireTexture" => {
            writes[0] = (x[2], 4);
            (0, 1)
        }
        _ => return objects(cpu, name),
    };
    admit_cpu_access(cpu, &reads[..nr], &writes[..nw])
}

fn objects(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    if name.starts_with("nvnSamplerBuilderGet") {
        return sampler_queries(cpu, name);
    }
    let x = &cpu.x;
    // These are the concrete CPU ABI objects owned by their builders/setters.
    // Admit the bounded object before a partial field store preserves its neighbours.
    let object = [
        ("nvnMemoryPoolBuilder", 32),
        ("nvnBufferBuilder", 32),
        ("nvnTextureBuilder", 88),
        ("nvnTextureView", 16),
        ("nvnSamplerBuilder", 56),
        ("nvnQueueBuilder", 64),
        ("nvnWindowBuilder", 64),
        ("nvnEventBuilder", 16),
        ("nvnDeviceBuilder", 4),
        ("nvnBlendState", 8),
        ("nvnColorState", 4),
        ("nvnChannelMaskState", 4),
        ("nvnPolygonState", 4),
        ("nvnDepthStencilState", 8),
        ("nvnVertexAttribState", 4),
        ("nvnVertexStreamState", 8),
        ("nvnMultisampleState", 10),
    ]
    .into_iter()
    .find_map(|(prefix, bytes)| name.strip_prefix(prefix).map(|op| (bytes, op)));
    let Some((bytes, op)) = object else {
        return sampler_queries(cpu, name);
    };
    let mut reads = [(0, 0); 3];
    let mut writes = [(0, 0); 6];
    reads[0] = (x[0], bytes);
    let mut nr = 1;
    let mut nw = 0;
    if op.starts_with("Set") {
        writes[0] = (x[0], bytes);
        nw = 1;
    }
    match name {
        "nvnSamplerBuilderSetBorderColor"
        | "nvnSamplerBuilderSetBorderColori"
        | "nvnSamplerBuilderSetBorderColorui" => {
            reads[nr] = (x[1], 16);
            nr += 1;
        }
        "nvnWindowBuilderSetTextures" => {
            reads[nr] = (x[2], array_bytes(x[1], 4, 8));
            nr += 1;
        }
        "nvnTextureBuilderGetPackagedTextureLayout" => {
            writes[nw] = (x[1], 8);
            nw += 1;
        }
        "nvnTextureBuilderGetSwizzle" | "nvnTextureViewGetSwizzle" => {
            for i in 1..=4 {
                writes[nw] = (x[i], 4);
                nw += 1;
            }
        }
        "nvnTextureViewGetLevels" | "nvnTextureViewGetLayers" => {
            for i in 1..=2 {
                writes[nw] = (x[i], 4);
                nw += 1;
            }
        }
        "nvnTextureViewGetFormat"
        | "nvnTextureViewGetTarget"
        | "nvnTextureViewGetDepthStencilMode" => {
            writes[nw] = (x[1], 4);
            nw += 1;
        }
        "nvnTextureBuilderSetPackagedTextureLayout" => {
            reads[nr] = (x[1], 8);
            nr += 1;
        }
        "nvnBlendStateGetBlendFunc" => {
            for i in 1..=4 {
                writes[nw] = (x[i], 4);
                nw += 1;
            }
        }
        "nvnBlendStateGetBlendEquation" | "nvnVertexAttribStateGetFormat" => {
            for i in 1..=2 {
                writes[nw] = (x[i], 4);
                nw += 1;
            }
        }
        "nvnChannelMaskStateGetChannelMask" => {
            for i in 2..=5 {
                writes[nw] = (x[i], 1);
                nw += 1;
            }
        }
        "nvnDepthStencilStateGetStencilOp" => {
            for i in 2..=4 {
                writes[nw] = (x[i], 4);
                nw += 1;
            }
        }
        _ => {}
    }
    admit_cpu_access(cpu, &reads[..nr], &writes[..nw])?;
    sampler_queries(cpu, name)
}

fn sampler_queries(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    let (builder, field) = if let Some(field) = name.strip_prefix("nvnSamplerBuilderGet") {
        (true, field)
    } else if let Some(field) = name.strip_prefix("nvnSamplerGet") {
        (false, field)
    } else {
        return Ok(());
    };
    let x = &cpu.x;
    let reads = [(x[0], if builder { 52 } else { 48 })];
    let mut writes = [(0, 0); 3];
    let nw = match field {
        "MinMagFilter" | "Compare" | "LodClamp" => 2,
        "WrapMode" => 3,
        "BorderColor" | "BorderColori" | "BorderColorui" => {
            writes[0] = (x[1], 16);
            1
        }
        _ => 0,
    };
    if !matches!(field, "BorderColor" | "BorderColori" | "BorderColorui") {
        for i in 0..nw {
            writes[i] = (x[i + 1], 4);
        }
    }
    admit_cpu_access(cpu, &reads, &writes[..nw])
}
