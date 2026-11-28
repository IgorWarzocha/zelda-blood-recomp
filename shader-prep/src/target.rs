//! Offline projection of recorded device capabilities into native shader requests.
use shader::native as n;

#[derive(Clone, Copy, Debug)]
pub(super) struct CpuPreparationTarget {
    pub(super) compute_subgroup_size: u32,
    pub(super) dynamic_texture_offsets: bool,
    pub(super) cooperative_matrix: bool,
    pub(super) vulkan_memory_model: bool,
    pub(super) preserved_float16: bool,
    pub(super) shader_fma: n::FmaFeatures,
    pub(super) denorm_flush_32: bool,
    pub(super) sampled_limit: u32,
    /// Subgroup size when a compute workgroup is too large to pin to 32 lanes.
    pub(super) device_subgroup_size: u32,
    /// `maxComputeWorkgroupSubgroups`. `u32::MAX` means every workgroup fits.
    pub(super) max_compute_workgroup_subgroups: u32,
}

impl CpuPreparationTarget {
    pub(super) fn original_specialization(
        self,
        source: &n::Source,
    ) -> Result<n::Specialization, String> {
        // Archive-eligible compute uses no typed descriptors.
        let subgroup = source
            .info()
            .map(|info| self.compute_program_subgroup(info.local_size))
            .unwrap_or(self.compute_subgroup_size);
        self.project_native(source, Default::default(), subgroup, 0)
    }

    /// Size used when a compute workgroup can be pinned to 32 lanes, otherwise
    /// the device subgroup size. `max_compute_workgroup_subgroups == u32::MAX`
    /// means every workgroup fits.
    pub(super) fn compute_program_subgroup(self, local_size: [u32; 3]) -> u32 {
        self.subgroup_for(self.compute_subgroup_size, local_size)
    }

    /// `requested` is 32 when the stage is pinned. Compute, task, and mesh
    /// workgroups that do not fit use the device subgroup size instead.
    pub(super) fn subgroup_for(self, requested: u32, local_size: [u32; 3]) -> u32 {
        let invocations = u64::from(local_size[0])
            .saturating_mul(u64::from(local_size[1]))
            .saturating_mul(u64::from(local_size[2]));
        let limit = 32u64.saturating_mul(u64::from(self.max_compute_workgroup_subgroups));
        if requested == 32 && invocations > limit {
            match self.device_subgroup_size {
                0 => requested,
                size => size,
            }
        } else {
            requested
        }
    }

    pub(super) fn project_native(
        self,
        source: &n::Source,
        spec: n::Specialization,
        subgroup_size: u32,
        sampled_limit: u32,
    ) -> Result<n::Specialization, String> {
        n::NativeDeviceSpecialization {
            sampled_limit,
            subgroup_size,
            cooperative_matrix: self.cooperative_matrix,
            vulkan_memory_model: self.vulkan_memory_model,
            preserved_float16: self.preserved_float16,
            shader_fma: self.shader_fma,
            denorm_flush_32: self.denorm_flush_32,
            dynamic_texture_offsets: self.dynamic_texture_offsets,
        }
        .project(source, spec)
        .map_err(|e| e.to_string())
    }
}
