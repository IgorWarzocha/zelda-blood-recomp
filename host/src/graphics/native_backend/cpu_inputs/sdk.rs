//! NVN CPU object and data operands, resolved before acquiring their owners.
use super::*;

#[derive(Clone, Copy)]
pub(crate) enum SdkInput {
    None,
    QueueSubmitCommands,
    InitPair {
        read_bytes: u64,
        write_bytes: u64,
    },
    WriteArg0(u64),
    WriteArg1(u64),
    WriteArg2(u64),
    MemoryPoolFinalize,
    MemoryPoolMapVirtual,
    ReadArg0Offset {
        offset: u64,
        len: u64,
    },
    ReadArg2(u64),
    ReadArg3(u64),
    TextureGetSwizzle,
    TextureTexels,
    EventBuilderGetStorage,
    Object {
        bytes: u64,
        is_set: bool,
        extra: ObjectExtra,
    },
    SamplerQuery {
        builder: bool,
        kind: SamplerQueryKind,
    },
    Shader(shaders::ShaderInput),
}

#[derive(Clone, Copy)]
pub(crate) enum ObjectExtra {
    None,
    ReadArg1(u64),
    WindowBuilderSetTextures,
    WriteArg1(u64),
    WriteArgs1To4Four,
    WriteArgs1To2Four,
    WriteArgs2To5One,
    WriteArgs2To4Four,
}

#[derive(Clone, Copy)]
pub(crate) enum SamplerQueryKind {
    None,
    TwoU32,
    ThreeU32,
    BorderColor16,
}

pub(in crate::graphics::native_backend) const fn classify(owner: Owner, name: &str) -> SdkInput {
    use SdkInput as S;
    if matches!(owner, Owner::Recorder | Owner::Unsupported) {
        return S::None;
    }
    let bytes = name.as_bytes();
    if route::suffix(bytes, b"SetDebugLabel") {
        return S::None;
    }
    match bytes {
        b"nvnQueueSubmitCommands" => return S::QueueSubmitCommands,
        b"nvnDeviceInitialize" => {
            return S::InitPair {
                read_bytes: 4,
                write_bytes: 32,
            };
        }
        b"nvnDeviceFinalize"
        | b"nvnBufferFinalize"
        | b"nvnTextureFinalize"
        | b"nvnSamplerFinalize"
        | b"nvnQueueFinalize"
        | b"nvnSyncFinalize"
        | b"nvnEventFinalize"
        | b"nvnWindowFinalize" => return S::WriteArg0(4),
        b"nvnDeviceSetWindowOriginMode"
        | b"nvnDeviceSetDepthMode"
        | b"nvnDeviceInstallDebugCallback" => return S::WriteArg0(32),
        b"nvnDeviceGetInteger" | b"nvnWindowAcquireTexture" => return S::WriteArg2(4),
        b"nvnMemoryPoolInitialize" => {
            return S::InitPair {
                read_bytes: 32,
                write_bytes: 56,
            };
        }
        b"nvnMemoryPoolFinalize" => return S::MemoryPoolFinalize,
        b"nvnMemoryPoolMapVirtual" => return S::MemoryPoolMapVirtual,
        b"nvnMemoryPoolGetBufferAddress"
        | b"nvnTexturePoolGetMemoryOffset"
        | b"nvnSamplerPoolGetMemoryOffset" => return S::ReadArg0Offset { offset: 8, len: 8 },
        b"nvnMemoryPoolGetSize" => return S::ReadArg0Offset { offset: 16, len: 8 },
        b"nvnMemoryPoolGetFlags" => return S::ReadArg0Offset { offset: 4, len: 4 },
        b"nvnBufferInitialize" => {
            return S::InitPair {
                read_bytes: 32,
                write_bytes: 40,
            };
        }
        b"nvnTextureInitialize" => {
            return S::InitPair {
                read_bytes: 88,
                write_bytes: 128,
            };
        }
        b"nvnTextureGetSwizzle" => return S::TextureGetSwizzle,
        b"nvnTextureGetMemoryPool" => {
            return S::ReadArg0Offset {
                offset: 104,
                len: 8,
            };
        }
        b"nvnTextureReadTexels"
        | b"nvnTextureReadTexelsStrided"
        | b"nvnTextureWriteTexels"
        | b"nvnTextureWriteTexelsStrided"
        | b"nvnTextureFlushTexels"
        | b"nvnTextureInvalidateTexels" => return S::TextureTexels,
        b"nvnTexturePoolInitialize"
        | b"nvnSamplerPoolInitialize"
        | b"nvnTexturePoolFinalize"
        | b"nvnSamplerPoolFinalize" => return S::WriteArg0(24),
        b"nvnTexturePoolGetMemoryPool" | b"nvnSamplerPoolGetMemoryPool" => {
            return S::ReadArg0Offset { offset: 0, len: 8 };
        }
        b"nvnTexturePoolGetSize" | b"nvnSamplerPoolGetSize" => {
            return S::ReadArg0Offset { offset: 16, len: 4 };
        }
        b"nvnTexturePoolRegisterTexture" | b"nvnTexturePoolRegisterImage" => {
            return S::ReadArg3(16);
        }
        b"nvnSamplerPoolRegisterSampler" => return S::ReadArg2(48),
        b"nvnSamplerPoolRegisterSamplerBuilder" => return S::ReadArg2(52),
        b"nvnSamplerInitialize" => {
            return S::InitPair {
                read_bytes: 52,
                write_bytes: 48,
            };
        }
        b"nvnCommandBufferInitialize" => return S::WriteArg0(0xa0),
        b"nvnQueueInitialize" => {
            return S::InitPair {
                read_bytes: 16,
                write_bytes: 40,
            };
        }
        b"nvnSyncInitialize" => return S::WriteArg0(16),
        b"nvnEventInitialize" => {
            return S::InitPair {
                read_bytes: 16,
                write_bytes: 16,
            };
        }
        b"nvnEventBuilderGetStorage" => return S::EventBuilderGetStorage,
        b"nvnWindowInitialize" => {
            return S::InitPair {
                read_bytes: 64,
                write_bytes: 4,
            };
        }
        b"nvnWindowGetCrop" => return S::WriteArg1(16),
        _ => {}
    }
    if let Some(shader) = shaders::classify(bytes) {
        return S::Shader(shader);
    }
    if let Some(field) = route::strip_prefix(bytes, b"nvnSamplerBuilderGet") {
        return S::SamplerQuery {
            builder: true,
            kind: classify_sampler_field(field),
        };
    }
    if let Some((obj_bytes, op)) = match_object_prefix(bytes) {
        let is_set = route::prefix(op, b"Set");
        let extra = match bytes {
            b"nvnSamplerBuilderSetBorderColor"
            | b"nvnSamplerBuilderSetBorderColori"
            | b"nvnSamplerBuilderSetBorderColorui" => ObjectExtra::ReadArg1(16),
            b"nvnWindowBuilderSetTextures" => ObjectExtra::WindowBuilderSetTextures,
            b"nvnTextureBuilderGetPackagedTextureLayout" => ObjectExtra::WriteArg1(8),
            b"nvnTextureBuilderGetSwizzle"
            | b"nvnTextureViewGetSwizzle"
            | b"nvnBlendStateGetBlendFunc" => ObjectExtra::WriteArgs1To4Four,
            b"nvnTextureViewGetLevels"
            | b"nvnTextureViewGetLayers"
            | b"nvnBlendStateGetBlendEquation"
            | b"nvnVertexAttribStateGetFormat" => ObjectExtra::WriteArgs1To2Four,
            b"nvnTextureViewGetFormat"
            | b"nvnTextureViewGetTarget"
            | b"nvnTextureViewGetDepthStencilMode" => ObjectExtra::WriteArg1(4),
            b"nvnTextureBuilderSetPackagedTextureLayout" => ObjectExtra::ReadArg1(8),
            b"nvnChannelMaskStateGetChannelMask" => ObjectExtra::WriteArgs2To5One,
            b"nvnDepthStencilStateGetStencilOp" => ObjectExtra::WriteArgs2To4Four,
            _ => ObjectExtra::None,
        };
        return S::Object {
            bytes: obj_bytes,
            is_set,
            extra,
        };
    }
    if let Some(field) = route::strip_prefix(bytes, b"nvnSamplerGet") {
        return S::SamplerQuery {
            builder: false,
            kind: classify_sampler_field(field),
        };
    }
    S::None
}

const fn classify_sampler_field(field: &[u8]) -> SamplerQueryKind {
    match field {
        b"MinMagFilter" | b"Compare" | b"LodClamp" => SamplerQueryKind::TwoU32,
        b"WrapMode" => SamplerQueryKind::ThreeU32,
        b"BorderColor" | b"BorderColori" | b"BorderColorui" => SamplerQueryKind::BorderColor16,
        _ => SamplerQueryKind::None,
    }
}

const fn match_object_prefix(bytes: &[u8]) -> Option<(u64, &[u8])> {
    const TABLE: &[(&[u8], u64)] = &[
        (b"nvnMemoryPoolBuilder", 32),
        (b"nvnBufferBuilder", 32),
        (b"nvnTextureBuilder", 88),
        (b"nvnTextureView", 16),
        (b"nvnSamplerBuilder", 56),
        (b"nvnQueueBuilder", 64),
        (b"nvnWindowBuilder", 64),
        (b"nvnEventBuilder", 16),
        (b"nvnDeviceBuilder", 4),
        (b"nvnBlendState", 8),
        (b"nvnColorState", 4),
        (b"nvnChannelMaskState", 4),
        (b"nvnPolygonState", 4),
        (b"nvnDepthStencilState", 8),
        (b"nvnVertexAttribState", 4),
        (b"nvnVertexStreamState", 8),
        (b"nvnMultisampleState", 10),
    ];
    let mut i = 0;
    while i < TABLE.len() {
        let (prefix, size) = TABLE[i];
        if let Some(rest) = route::strip_prefix(bytes, prefix) {
            return Some((size, rest));
        }
        i += 1;
    }
    None
}

#[inline]
pub(super) fn prepare(cpu: &mut cpu::Cpu, kind: SdkInput) -> Result<(), BootFault> {
    use SdkInput as S;
    let x = &cpu.x;
    match kind {
        S::None => return Ok(()),
        S::Shader(shader) => return shaders::prepare(cpu, shader),
        S::Object {
            bytes,
            is_set,
            extra: ObjectExtra::None,
        } => {
            return if is_set {
                admit_cpu_rw_same(cpu, x[0], bytes)
            } else {
                admit_cpu_1(cpu, x[0], bytes, false)
            };
        }
        S::InitPair {
            read_bytes,
            write_bytes,
        } => return admit_cpu_rw(cpu, (x[1], read_bytes), (x[0], write_bytes)),
        S::WriteArg0(bytes) => return admit_cpu_1(cpu, x[0], bytes, true),
        S::WriteArg1(bytes) => return admit_cpu_1(cpu, x[1], bytes, true),
        S::WriteArg2(bytes) => return admit_cpu_1(cpu, x[2], bytes, true),
        S::ReadArg0Offset { offset, len } => {
            return admit_cpu_1(cpu, x[0].saturating_add(offset), len, false);
        }
        S::ReadArg2(bytes) => return admit_cpu_1(cpu, x[2], bytes, false),
        S::ReadArg3(bytes) => return admit_cpu_1(cpu, x[3], bytes, false),
        S::QueueSubmitCommands => {
            return admit_cpu_1(cpu, x[2], array_bytes(x[1], 65536, 8), false);
        }
        S::MemoryPoolFinalize => return admit_cpu_rw_same(cpu, x[0], 56),
        S::MemoryPoolMapVirtual => {
            return admit_cpu_1(cpu, x[2], array_bytes(x[1], i32::MAX as usize, 40), false);
        }
        S::TextureTexels => return admit_cpu_2_reads(cpu, (x[1], 16), (x[2], 24)),
        _ => {}
    }
    prepare_multi(cpu, kind)
}

fn prepare_multi(cpu: &mut cpu::Cpu, kind: SdkInput) -> Result<(), BootFault> {
    use SdkInput as S;
    let x = &cpu.x;
    let mut reads = [(0, 0); 6];
    let mut writes = [(0, 0); 6];
    let (nr, nw) = match kind {
        S::TextureGetSwizzle => {
            for i in 1..=4 {
                writes[i - 1] = (x[i], 4);
            }
            (0, 4)
        }
        S::EventBuilderGetStorage => {
            reads[0] = (x[0], 16);
            writes[0] = (x[1], 8);
            writes[1] = (x[2], 8);
            (1, 2)
        }
        S::Object {
            bytes,
            is_set,
            extra,
        } => {
            reads[0] = (x[0], bytes);
            let mut nr = 1;
            let mut nw = 0;
            if is_set {
                writes[0] = (x[0], bytes);
                nw = 1;
            }
            match extra {
                ObjectExtra::None => {}
                ObjectExtra::ReadArg1(len) => {
                    reads[nr] = (x[1], len);
                    nr += 1;
                }
                ObjectExtra::WindowBuilderSetTextures => {
                    reads[nr] = (x[2], array_bytes(x[1], 4, 8));
                    nr += 1;
                }
                ObjectExtra::WriteArg1(len) => {
                    writes[nw] = (x[1], len);
                    nw += 1;
                }
                ObjectExtra::WriteArgs1To4Four => {
                    for i in 1..=4 {
                        writes[nw] = (x[i], 4);
                        nw += 1;
                    }
                }
                ObjectExtra::WriteArgs1To2Four => {
                    for i in 1..=2 {
                        writes[nw] = (x[i], 4);
                        nw += 1;
                    }
                }
                ObjectExtra::WriteArgs2To5One => {
                    for i in 2..=5 {
                        writes[nw] = (x[i], 1);
                        nw += 1;
                    }
                }
                ObjectExtra::WriteArgs2To4Four => {
                    for i in 2..=4 {
                        writes[nw] = (x[i], 4);
                        nw += 1;
                    }
                }
            }
            (nr, nw)
        }
        S::SamplerQuery { builder, kind } => {
            reads[0] = (x[0], if builder { 52 } else { 48 });
            let nw = match kind {
                SamplerQueryKind::None => 0,
                SamplerQueryKind::TwoU32 => {
                    writes[0] = (x[1], 4);
                    writes[1] = (x[2], 4);
                    2
                }
                SamplerQueryKind::ThreeU32 => {
                    writes[0] = (x[1], 4);
                    writes[1] = (x[2], 4);
                    writes[2] = (x[3], 4);
                    3
                }
                SamplerQueryKind::BorderColor16 => {
                    writes[0] = (x[1], 16);
                    1
                }
            };
            (1, nw)
        }
        _ => unreachable!(),
    };
    admit_cpu_access(cpu, &reads[..nr], &writes[..nw])
}
