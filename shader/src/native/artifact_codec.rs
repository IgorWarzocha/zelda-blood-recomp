//! Owned binary representation of the complete native artifact and specialization.
use super::*;

type ReadResult<T> = Result<T, &'static str>;
pub(super) trait Codec: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn get(input: &mut &[u8]) -> ReadResult<Self>;
}
impl Codec for u8 {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self);
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        let (&value, rest) = input.split_first().ok_or("truncated native artifact")?;
        *input = rest;
        Ok(value)
    }
}
impl Codec for u32 {
    fn put(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        let bytes = input.get(..4).ok_or("truncated native word")?;
        let value = Self::from_le_bytes(bytes.try_into().unwrap());
        *input = &input[4..];
        Ok(value)
    }
}
impl Codec for bool {
    fn put(&self, out: &mut Vec<u8>) {
        u8::from(*self).put(out);
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        match u8::get(input)? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("native boolean"),
        }
    }
}
impl<T: Codec> Codec for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u32).put(out);
        for value in self {
            value.put(out);
        }
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        let len = u32::get(input)? as usize;
        // Every encoded element consumes at least one byte. Bound allocations
        // by authenticated payload size before allocating or decoding.
        if len > input.len() {
            return Err("native vector extent");
        }
        (0..len).map(|_| T::get(input)).collect()
    }
}
impl<T: Codec, const N: usize> Codec for [T; N] {
    fn put(&self, out: &mut Vec<u8>) {
        for value in self {
            value.put(out);
        }
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        let values = (0..N)
            .map(|_| T::get(input))
            .collect::<ReadResult<Vec<_>>>()?;
        values.try_into().map_err(|_| "native array extent")
    }
}
impl<T: Codec> Codec for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        if let Some(value) = self {
            value.put(out);
        }
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        if bool::get(input)? {
            Ok(Some(T::get(input)?))
        } else {
            Ok(None)
        }
    }
}
macro_rules! record {
    ($ty:ident { $($field:ident),* $(,)? }) => {
        impl Codec for $ty {
            fn put(&self, out: &mut Vec<u8>) { $(self.$field.put(out);)* }
            fn get(input: &mut &[u8]) -> ReadResult<Self> {
                Ok(Self { $($field: Codec::get(input)?,)* })
            }
        }
    };
}
macro_rules! enumeration {
    ($ty:ident { $($tag:literal => $variant:ident),* $(,)? }) => {
        impl Codec for $ty {
            fn put(&self, out: &mut Vec<u8>) {
                let tag: u8 = match self { $(Self::$variant => $tag,)* };
                tag.put(out);
            }
            fn get(input: &mut &[u8]) -> ReadResult<Self> {
                match u8::get(input)? { $($tag => Ok(Self::$variant),)* _ => Err("native enum tag") }
            }
        }
    };
}
enumeration!(Stage { 0 => Vertex, 1 => TessControl, 2 => TessEval, 3 => Geometry,
    4 => Fragment, 5 => Compute, 6 => Task, 7 => Mesh });
enumeration!(Scalar { 0 => Float, 1 => Sint, 2 => Uint });
enumeration!(ControlFlow { 0 => Structured, 1 => BlockDispatch, 2 => InstructionDispatch });
enumeration!(ImageShape { 0 => D1, 1 => D2, 2 => D3, 3 => Cube, 4 => Buffer });
enumeration!(ImageKind { 0 => Sampled, 1 => Storage });
enumeration!(GeometryInput { 0 => Points, 1 => Lines, 2 => LinesAdjacency,
    3 => Triangles, 4 => TrianglesAdjacency });
enumeration!(MeshOutput { 0 => Points, 1 => Lines, 2 => Triangles });
enumeration!(TessDomain { 0 => Triangles, 1 => Quads, 2 => Isolines });
enumeration!(TessSpacing { 0 => Equal, 1 => FractionalEven, 2 => FractionalOdd });
impl Codec for DriverKind {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Self::Compute => 0u8.put(out),
            Self::Graphics { storage_byte } => {
                1u8.put(out);
                storage_byte.put(out);
            }
        }
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        match u8::get(input)? {
            0 => Ok(Self::Compute),
            1 => Ok(Self::Graphics {
                storage_byte: Codec::get(input)?,
            }),
            _ => Err("native driver tag"),
        }
    }
}
impl Codec for ImageHandle {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Self::Constant { bank, byte } => {
                0u8.put(out);
                bank.put(out);
                byte.put(out);
            }
            Self::Register { index, uniform } => {
                1u8.put(out);
                index.put(out);
                uniform.put(out);
            }
        }
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        match u8::get(input)? {
            0 => Ok(Self::Constant {
                bank: Codec::get(input)?,
                byte: Codec::get(input)?,
            }),
            1 => Ok(Self::Register {
                index: Codec::get(input)?,
                uniform: Codec::get(input)?,
            }),
            _ => Err("native image handle tag"),
        }
    }
}
record!(ConstantUse {
    bank,
    minimum_bytes,
    indexed
});
record!(Io {
    location,
    component,
    scalar,
    flat,
    per_primitive
});
record!(ImageBinding {
    binding,
    count,
    kind,
    shape,
    component,
    arrayed,
    multisampled,
    depth,
    format,
    access,
    instructions,
    texel_swizzle
});
impl Codec for SamplerBinding {
    fn put(&self, out: &mut Vec<u8>) {
        self.binding.put(out);
        self.count.put(out);
        self.address_modes.put(out);
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        let sampler = Self {
            binding: Codec::get(input)?,
            count: Codec::get(input)?,
            address_modes: Codec::get(input)?,
        };
        if !sampler.valid_policy() {
            return Err("native sampler policy layout");
        }
        Ok(sampler)
    }
}
record!(ImageUse {
    instruction,
    opcode,
    handle,
    kind,
    dimension,
    comparison,
    access
});
record!(FmaFeatures { float16, float32 });
record!(RequiredFeatures {
    cooperative_matrix,
    vulkan_memory_model,
    preserved_float16,
    denorm_flush_32,
    storage8,
    storage16,
    buffer_int64_atomics,
    shared_int64_atomics,
    storage_image_read_without_format,
    storage_image_write_without_format,
    runtime_descriptor_array,
    shader_fma
});
record!(Interface {
    control_flow,
    constants,
    first_instance_constant,
    images,
    samplers,
    image_uses,
    inputs,
    outputs,
    global_access,
    local_bytes,
    shared_bytes,
    required_subgroup,
    writes_shading_rate,
    required_features
});
record!(DriverLayout {
    kind,
    roots,
    uniform_buffers,
    storage_buffers,
    textures,
    images
});
record!(ProgramInfo {
    stage,
    local_size,
    local_bytes,
    shared_bytes,
    constants_offset,
    constants_bytes,
    driver,
    fragment_mask,
    fragment_depth,
    fragment_sample_mask,
    output_topology,
    max_output_vertices,
    invocations
});
impl Codec for Artifact {
    fn put(&self, out: &mut Vec<u8>) {
        self.fingerprint.put(out);
        self.abi_version.put(out);
        self.stage.put(out);
        self.spirv.put(out);
        self.interface.put(out);
        self.local_size.put(out);
        self.program.put(out);
        self.mesh_output.put(out);
    }
    fn get(input: &mut &[u8]) -> ReadResult<Self> {
        Ok(Self {
            fingerprint: Codec::get(input)?,
            abi_version: Codec::get(input)?,
            stage: Codec::get(input)?,
            spirv: Codec::get(input)?,
            interface: Codec::get(input)?,
            local_size: Codec::get(input)?,
            program: Codec::get(input)?,
            mesh_output: Codec::get(input)?,
        })
    }
}
record!(TessEval {
    domain,
    spacing,
    clockwise,
    point_mode
});
record!(Specialization {
    fault_capture,
    cooperative_matrix,
    dynamic_texture_offsets,
    images,
    samplers,
    inputs,
    fragment_outputs,
    subgroup_size,
    geometry_input,
    patch_vertices,
    tess_eval,
    preserved_float16,
    denorm_flush_32,
    runtime_sampled_images,
    vulkan_memory_model,
    readonly_constant_banks,
    qualified_constant_banks,
    shader_fma,
    fault_reporting,
    alpha_test
});

/// Read each historical schema's actual fields. Earlier requests do not
/// establish the newly admitted per-bank mask; schemas before 6 lack a mask.
pub(super) fn graphics_specialization_legacy(
    input: &mut &[u8],
    schema: u8,
) -> ReadResult<Specialization> {
    if !(1..=10).contains(&schema) {
        return Err("legacy graphics request schema");
    }
    let fault_capture = Codec::get(input)?;
    let cooperative_matrix = Codec::get(input)?;
    let dynamic_texture_offsets = Codec::get(input)?;
    let images = Codec::get(input)?;
    let samplers = Codec::get(input)?;
    let inputs = Codec::get(input)?;
    let fragment_outputs = Codec::get(input)?;
    let subgroup_size = Codec::get(input)?;
    let geometry_input = Codec::get(input)?;
    let patch_vertices = Codec::get(input)?;
    let tess_eval = Codec::get(input)?;
    let preserved_float16 = schema >= 2 && bool::get(input)?;
    let denorm_flush_32 = schema >= 3 && bool::get(input)?;
    let runtime_sampled_images = schema >= 4 && bool::get(input)?;
    let vulkan_memory_model = schema >= 5 && bool::get(input)?;
    let readonly_constant_banks = if schema >= 6 { u32::get(input)? } else { 0 };
    let qualified_constant_banks = if schema >= 9 {
        u32::get(input)?
    } else {
        if schema >= 7 {
            let _legacy_domain = bool::get(input)?;
        }
        0
    };
    let shader_fma = if schema >= 8 {
        FmaFeatures::get(input)?
    } else {
        FmaFeatures::default()
    };
    let fault_reporting = schema >= 10 && bool::get(input)?;
    Ok(Specialization {
        fault_capture,
        fault_reporting,
        cooperative_matrix,
        dynamic_texture_offsets,
        images,
        samplers,
        inputs,
        alpha_test: false,
        fragment_outputs,
        subgroup_size,
        geometry_input,
        patch_vertices,
        tess_eval,
        preserved_float16,
        denorm_flush_32,
        runtime_sampled_images,
        vulkan_memory_model,
        readonly_constant_banks,
        qualified_constant_banks,
        shader_fma,
    })
}
