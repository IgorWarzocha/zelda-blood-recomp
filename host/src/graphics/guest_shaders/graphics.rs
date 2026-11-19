//! Link the original stage code against the consumer's actual Vulkan IO.
use super::*;
use nvn::abi as vk;

#[derive(Default)]
pub(crate) struct GraphicsInterface {
    pub inputs: Vec<n::Io>,
    pub colors: Vec<n::Scalar>,
    pub geometry_input: Option<n::GeometryInput>,
    pub patch_vertices: u32,
    pub tess_eval: Option<n::TessEval>,
}

impl GraphicsInterface {
    pub fn color_formats(&mut self, formats: impl IntoIterator<Item = vk::Format>) {
        self.colors = formats.into_iter().map(scalar).collect();
    }

    pub fn attribute(&mut self, location: u32, format: vk::Format) {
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
            n::Stage::Vertex => spec.inputs.clone_from(&self.inputs),
            n::Stage::Fragment => spec.fragment_outputs.clone_from(&self.colors),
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
