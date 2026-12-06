//! Link the original stage code against the consumer's actual Vulkan IO.
use super::*;
use nvn::abi as vk;

#[derive(Default, PartialEq)]
pub(crate) struct GraphicsInterface {
    pub inputs: Vec<n::Io>,
    pub colors: Vec<n::Scalar>,
    pub alpha_test: bool,
    pub geometry_input: Option<n::GeometryInput>,
    pub patch_vertices: u32,
    pub tess_eval: Option<n::TessEval>,
    pub canonical_vertex_inputs: bool,
}

impl GraphicsInterface {
    pub fn canonical_vertex() -> Arc<Self> {
        static CANONICAL: std::sync::OnceLock<Arc<GraphicsInterface>> = std::sync::OnceLock::new();
        Arc::clone(CANONICAL.get_or_init(|| {
            Arc::new(Self {
                canonical_vertex_inputs: true,
                ..Self::default()
            })
        }))
    }

    pub(super) fn same_stage(&self, other: &Self, stage: n::Stage) -> bool {
        match stage {
            n::Stage::Vertex => {
                (self.canonical_vertex_inputs && other.canonical_vertex_inputs)
                    || (self.canonical_vertex_inputs == other.canonical_vertex_inputs
                        && self.inputs == other.inputs)
            }
            n::Stage::Fragment => {
                self.colors == other.colors && self.alpha_test == other.alpha_test
            }
            n::Stage::Geometry => self.geometry_input == other.geometry_input,
            n::Stage::TessControl | n::Stage::TessEval => {
                self.patch_vertices == other.patch_vertices && self.tess_eval == other.tess_eval
            }
            _ => true,
        }
    }

    pub fn color_formats(&mut self, formats: impl IntoIterator<Item = vk::Format>) {
        self.colors = formats.into_iter().map(scalar).collect();
    }

    pub fn attribute(&mut self, location: u32, format: vk::Format) {
        if self.canonical_vertex_inputs {
            return;
        }
        let scalar = scalar(format);
        self.inputs.extend((0..4).map(|component| n::Io {
            location,
            component,
            scalar,
            flat: false,
            per_primitive: false,
        }));
    }

    pub fn specialize(&self, stage: n::Stage, spec: &mut n::Specialization) {
        match stage {
            n::Stage::Vertex => {
                if !self.canonical_vertex_inputs {
                    spec.inputs.clone_from(&self.inputs);
                }
            }
            n::Stage::Fragment => {
                spec.fragment_outputs.clone_from(&self.colors);
                spec.alpha_test = self.alpha_test;
            }
            n::Stage::Geometry => spec.geometry_input = self.geometry_input,
            n::Stage::TessControl | n::Stage::TessEval => {
                spec.patch_vertices = self.patch_vertices;
                spec.tess_eval = self.tess_eval;
            }
            _ => {}
        }
    }
}

pub(super) const fn stage_flags(stage: n::Stage) -> vk::ShaderStageFlags {
    match stage {
        n::Stage::Vertex => vk::ShaderStageFlags::VERTEX,
        n::Stage::TessControl => vk::ShaderStageFlags::TESSELLATION_CONTROL,
        n::Stage::TessEval => vk::ShaderStageFlags::TESSELLATION_EVALUATION,
        n::Stage::Geometry => vk::ShaderStageFlags::GEOMETRY,
        n::Stage::Fragment => vk::ShaderStageFlags::FRAGMENT,
        n::Stage::Compute => vk::ShaderStageFlags::COMPUTE,
        n::Stage::Task => vk::ShaderStageFlags::TASK_EXT,
        n::Stage::Mesh => vk::ShaderStageFlags::MESH_EXT,
    }
}

/// Use structured compiler metadata rather than scanning its validated SPIR-V.
pub(super) fn qualify(shader: &n::Artifact, device: &nvn::GpuCaps) -> Result<(), BootFault> {
    let interface = &shader.interface;
    let needs = interface.required_features;
    let image_arrays = |kind| {
        interface
            .images
            .iter()
            .any(|image| image.kind == kind && image.count > 1)
    };
    let sampler_arrays = interface.samplers.iter().any(|sampler| sampler.count > 1);
    let hardware = [
        (
            interface.writes_shading_rate,
            device.fragment_rates.as_ref().is_some_and(|c| c.primitive)
                && (shader.stage != n::Stage::Mesh || device.mesh_rate),
            "primitive shading-rate output",
        ),
        (
            shader.stage == n::Stage::Task,
            device.task_shader,
            "task stage",
        ),
        (
            shader.stage == n::Stage::Mesh,
            device.mesh_shader,
            "mesh stage",
        ),
        (
            shader.stage == n::Stage::Geometry,
            device.core.geometry_shader != 0,
            "geometry stage",
        ),
        (
            matches!(shader.stage, n::Stage::TessControl | n::Stage::TessEval),
            device.core.tessellation_shader != 0,
            "tessellation stages",
        ),
        (
            needs.shader_fma.float16,
            device.shader_fma_float16,
            "exact F16 FMA",
        ),
        (
            needs.shader_fma.float32,
            device.shader_fma_float32,
            "exact F32 FMA",
        ),
        (needs.storage8, device.storage8, "8-bit storage"),
        (needs.storage16, device.storage16, "16-bit storage"),
        (
            needs.buffer_int64_atomics,
            device.int64_buffer_atomics,
            "64-bit buffer atomics",
        ),
        (
            needs.shared_int64_atomics,
            device.int64_shared_atomics,
            "64-bit shared atomics",
        ),
        (
            interface
                .images
                .iter()
                .any(n::ImageBinding::requires_extended_storage_formats),
            device.core.shader_storage_image_extended_formats != 0,
            "extended storage image formats",
        ),
        (
            needs.storage_image_read_without_format,
            device.core.shader_storage_image_read_without_format != 0,
            "unformatted storage image read",
        ),
        (
            needs.storage_image_write_without_format,
            device.core.shader_storage_image_write_without_format != 0,
            "unformatted storage image write",
        ),
        (
            image_arrays(n::ImageKind::Sampled) || sampler_arrays,
            device.sampled_nonuniform,
            "sampled descriptor array indexing",
        ),
        (
            image_arrays(n::ImageKind::Storage),
            device.storage_nonuniform,
            "storage descriptor array indexing",
        ),
        (
            interface.required_subgroup.is_some(),
            device.subgroup_stages.contains(stage_flags(shader.stage)),
            "subgroup execution for the shader stage",
        ),
        (
            needs.vulkan_memory_model,
            device.vulkan_memory_model,
            "Vulkan memory model with device scope",
        ),
        (
            needs.cooperative_matrix,
            device.cooperative_matrix
                && shader.stage == n::Stage::Compute
                && interface.required_subgroup == Some(32)
                && device
                    .subgroup32_stages
                    .contains(vk::ShaderStageFlags::COMPUTE)
                && shader.local_size[0].is_multiple_of(32),
            "F16 cooperative matrix with full 32-lane compute subgroups",
        ),
    ];
    if let Some((_, _, unavailable)) = hardware
        .into_iter()
        .find(|(needed, enabled, _)| *needed && !*enabled)
    {
        return Err(fault(format!(
            "native {:?} shader requires {unavailable}",
            shader.stage
        )));
    }
    Ok(())
}

use vk::Format as F;

pub(super) fn scalar(format: F) -> n::Scalar {
    match format {
        F::S8_UINT
        | F::R8_UINT
        | F::R8G8_UINT
        | F::R8G8B8_UINT
        | F::B8G8R8_UINT
        | F::R8G8B8A8_UINT
        | F::B8G8R8A8_UINT
        | F::A8B8G8R8_UINT_PACK32
        | F::R16_UINT
        | F::R16G16_UINT
        | F::R16G16B16_UINT
        | F::R16G16B16A16_UINT
        | F::R32_UINT
        | F::R32G32_UINT
        | F::R32G32B32_UINT
        | F::R32G32B32A32_UINT
        | F::A2B10G10R10_UINT_PACK32
        | F::A2R10G10B10_UINT_PACK32 => n::Scalar::Uint,
        F::R8_SINT
        | F::R8G8_SINT
        | F::R8G8B8_SINT
        | F::B8G8R8_SINT
        | F::R8G8B8A8_SINT
        | F::B8G8R8A8_SINT
        | F::A8B8G8R8_SINT_PACK32
        | F::R16_SINT
        | F::R16G16_SINT
        | F::R16G16B16_SINT
        | F::R16G16B16A16_SINT
        | F::R32_SINT
        | F::R32G32_SINT
        | F::R32G32B32_SINT
        | F::R32G32B32A32_SINT
        | F::A2B10G10R10_SINT_PACK32
        | F::A2R10G10B10_SINT_PACK32 => n::Scalar::Sint,
        _ => n::Scalar::Float,
    }
}
