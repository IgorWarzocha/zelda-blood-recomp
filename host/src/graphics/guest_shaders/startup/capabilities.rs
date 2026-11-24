//! Enabled device facts shared by live, startup and isolated compilation.
use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::graphics::guest_shaders) struct ShaderCaps {
    pub sampled_limit: u32,
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_size: u32,
    pub preserved_float16: bool,
    pub shader_fma: n::FmaFeatures,
    pub denorm_flush_32: bool,
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
}

impl From<&nvn::GpuCaps> for ShaderCaps {
    fn from(caps: &nvn::GpuCaps) -> Self {
        Self {
            sampled_limit: if caps.runtime_arrays && caps.sampled_nonuniform {
                caps.limits
                    .max_per_stage_descriptor_sampled_images
                    .min(caps.limits.max_descriptor_set_sampled_images)
            } else {
                0
            },
            subgroup32_stages: caps.subgroup32_stages,
            subgroup_size: caps.subgroup_size,
            preserved_float16: caps.preserved_float16,
            shader_fma: n::FmaFeatures {
                float16: caps.shader_fma_float16,
                float32: caps.shader_fma_float32,
            },
            denorm_flush_32: caps.denorm_flush_32,
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
            cooperative_matrix: caps.cooperative_matrix,
            vulkan_memory_model: caps.vulkan_memory_model,
        }
    }
}

impl ShaderCaps {
    pub(super) fn stage_width(self, stage: n::Stage) -> u32 {
        if self
            .subgroup32_stages
            .contains(graphics::stage_flags(stage))
        {
            32
        } else {
            self.subgroup_size
        }
    }

    pub(super) fn matrix_wave32(self) -> bool {
        self.cooperative_matrix
            && self
                .subgroup32_stages
                .contains(vk::ShaderStageFlags::COMPUTE)
    }

    pub(in crate::graphics::guest_shaders) fn specialize(
        self,
        source: &n::Source,
        spec: n::Specialization,
    ) -> Result<n::Specialization, BootFault> {
        n::NativeDeviceSpecialization {
            sampled_limit: self.sampled_limit,
            subgroup_size: self.stage_width(source.info().map_err(fault)?.stage),
            cooperative_matrix: self.matrix_wave32(),
            vulkan_memory_model: self.vulkan_memory_model,
            preserved_float16: self.preserved_float16,
            shader_fma: self.shader_fma,
            denorm_flush_32: self.denorm_flush_32,
            dynamic_texture_offsets: self.dynamic_texture_offsets,
        }
        .project(source, spec)
        .map_err(fault)
    }
}
