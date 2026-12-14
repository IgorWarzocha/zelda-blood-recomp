//! Enabled device facts shared by live, startup and isolated compilation.
use super::*;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::graphics::guest_shaders) struct ShaderCaps {
    pub sampled_limit: u32,
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_size: u32,
    /// `maxComputeWorkgroupSubgroups` for the device that will pin these shaders.
    pub max_compute_workgroup_subgroups: u32,
    pub preserved_float16: bool,
    pub shader_fma: n::FmaFeatures,
    pub denorm_flush_32: bool,
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
    pub canonical_vertex_inputs: bool,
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
            max_compute_workgroup_subgroups: caps.max_compute_workgroup_subgroups,
            preserved_float16: caps.preserved_float16,
            shader_fma: n::FmaFeatures {
                float16: caps.shader_fma_float16,
                float32: caps.shader_fma_float32,
            },
            denorm_flush_32: caps.denorm_flush_32,
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
            cooperative_matrix: caps.cooperative_matrix,
            vulkan_memory_model: caps.vulkan_memory_model,
            canonical_vertex_inputs: caps.canonical_vertex_inputs(),
        }
    }
}

impl ShaderCaps {
    /// Nominal width for a stage, before a particular workgroup is known.
    /// A zero local size still fits, so pinnable stages stay at 32 here.
    pub(super) fn stage_width(self, stage: n::Stage) -> u32 {
        self.subgroup_for(stage, [0, 0, 0])
    }

    /// 32 only when that stage may be pinned and, for compute, task, and mesh,
    /// the workgroup fits in `maxComputeWorkgroupSubgroups`.
    pub(in crate::graphics::guest_shaders) fn pins_subgroup32(
        self,
        stage: vk::ShaderStageFlags,
        local_size: [u32; 3],
    ) -> bool {
        if !self.subgroup32_stages.contains(stage) {
            return false;
        }
        let workgroup = stage.intersects(
            vk::ShaderStageFlags::COMPUTE
                | vk::ShaderStageFlags::TASK_EXT
                | vk::ShaderStageFlags::MESH_EXT,
        );
        if !workgroup {
            return true;
        }
        let invocations = u64::from(local_size[0])
            .saturating_mul(u64::from(local_size[1]))
            .saturating_mul(u64::from(local_size[2]));
        invocations <= 32u64.saturating_mul(u64::from(self.max_compute_workgroup_subgroups))
    }

    /// Pin an artifact to Wave32 when its stage requires it, while letting
    /// compact, structured Fragment shaders with zero guest warp instructions and
    /// no uniform-register image handles run in RADV's native Wave64
    /// (`ps_wave_size = 64`). Large high-VGPR branching fragment shaders stay
    /// Wave32 to preserve RDNA 4 occupancy and limit 64-lane branch divergence.
    pub(in crate::graphics::guest_shaders) fn pins_artifact_subgroup32(
        self,
        artifact: &n::Artifact,
    ) -> bool {
        const WAVE64_FRAGMENT_MAX_WORDS: usize = 24_000;
        let stage = graphics::stage_flags(artifact.stage);
        if !self.pins_subgroup32(stage, artifact.local_size) {
            return false;
        }
        if artifact.stage == n::Stage::Fragment
            && artifact.spirv.len() <= WAVE64_FRAGMENT_MAX_WORDS
            && artifact.interface.required_subgroup.is_none()
            && artifact.interface.control_flow == n::ControlFlow::Structured
            && !artifact.interface.image_uses.iter().any(|u| {
                matches!(u.handle, n::ImageHandle::Register { index, uniform: true } if index < 63)
            })
        {
            return false;
        }
        true
    }

    fn subgroup_for(self, stage: n::Stage, local_size: [u32; 3]) -> u32 {
        if self.pins_subgroup32(graphics::stage_flags(stage), local_size) {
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
        let info = source.info().map_err(fault)?;
        n::NativeDeviceSpecialization {
            sampled_limit: self.sampled_limit,
            subgroup_size: self.subgroup_for(info.stage, info.local_size),
            cooperative_matrix: self.matrix_wave32(),
            vulkan_memory_model: self.vulkan_memory_model,
            preserved_float16: self.preserved_float16,
            shader_fma: self.shader_fma,
            denorm_flush_32: self.denorm_flush_32,
            dynamic_texture_offsets: self.dynamic_texture_offsets,
            canonical_vertex_inputs: self.canonical_vertex_inputs,
        }
        .project(source, spec)
        .map_err(fault)
    }
}
