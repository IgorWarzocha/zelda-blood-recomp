//! Offline projection of recorded device capabilities into native shader requests.
use shader::native as n;

#[derive(Clone, Copy, Debug)]
pub struct CpuPreparationTarget {
    pub compute_subgroup_size: u32,
    pub graphics_subgroups: [u32; 8],
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
    pub preserved_float16: bool,
    pub shader_fma: n::FmaFeatures,
    pub denorm_flush_32: bool,
    pub sampled_limit: u32,
    pub canonical_vertex_inputs: bool,
    /// Subgroup size when a compute workgroup is too large to pin to 32 lanes.
    pub device_subgroup_size: u32,
    /// `maxComputeWorkgroupSubgroups`. `u32::MAX` means every workgroup fits.
    pub max_compute_workgroup_subgroups: u32,
}

impl CpuPreparationTarget {
    /// Nominate canonical Vertex sources whose real user-bank extents must
    /// still be qualified at invocation. Never guess bound extents or add
    /// alternatives for each bank or image-domain combination.
    pub(super) fn may_need_guarded_constants(
        self,
        program: n::ProgramInfo,
        constants: &[n::ConstantUse],
    ) -> bool {
        self.canonical_vertex_inputs
            && program.stage == n::Stage::Vertex
            && matches!(program.driver.kind, n::DriverKind::Graphics { .. })
            && constants
                .iter()
                .any(|used| (3..17).contains(&used.bank) && used.minimum_bytes != 0)
    }

    /// The ordinary Float image domain with the emitter's exact reached-load
    /// guards, used when an invocation cannot qualify its user bank spans.
    /// Keep the fast original separate; do not multiply image domains.
    pub fn original_guarded_constants(
        self,
        source: &n::Source,
    ) -> Result<Option<n::Specialization>, String> {
        if source.task().is_some() {
            return Ok(None);
        }
        let analysis = source.analysis().map_err(|e| e.to_string())?;
        if !self.may_need_guarded_constants(analysis.program, &analysis.native_constants) {
            return Ok(None);
        }
        let Some(mut spec) = self.original_fixed(source)? else {
            return Ok(None);
        };
        let user_cbuf_end = match analysis.program.stage {
            n::Stage::Geometry => 18u32,
            _ => 17u32,
        };
        let user_mask = ((1u32 << user_cbuf_end) - 1) & !0b111u32;
        if (spec.qualified_constant_banks & user_mask) == 0
            || (!spec.images.is_empty() && !spec.runtime_sampled_images)
        {
            return Ok(None);
        }
        spec.qualified_constant_banks &= !user_mask;
        Ok(Some(spec))
    }

    pub fn original_specialization(self, source: &n::Source) -> Result<n::Specialization, String> {
        self.original_fixed(source)?
            .ok_or_else(|| "source image uses are not eligible for canonical sampled layout".into())
    }

    /// The single direct heap layout for this source.
    pub fn original_fixed(
        self,
        source: &n::Source,
    ) -> Result<Option<n::Specialization>, String> {
        let info = source.info().map_err(|e| e.to_string())?;
        let analysis = source.analysis().map_err(|e| e.to_string())?;
        let Some(spec) = n::archive_shader_fixed(&analysis, self.sampled_limit)? else {
            return Ok(None);
        };
        self.project_original(source, info, spec).map(Some)
    }

    /// The same healthy constant domain as the original, with the two
    /// Float D2 bindings that exist when exactly one direct slot is null.
    pub fn original_split_sampled_slots(
        self,
        source: &n::Source,
    ) -> Result<Option<n::Specialization>, String> {
        if !self.canonical_vertex_inputs || source.task().is_some() {
            return Ok(None);
        }
        let analysis = source.analysis().map_err(|e| e.to_string())?;
        let Some(spec) = n::archive_vertex_sampled_slot_split(&analysis, self.sampled_limit)?
        else {
            return Ok(None);
        };
        self.project_original(source, analysis.program, spec)
            .map(Some)
    }

    pub fn original_domain(
        self,
        source: &n::Source,
        domain: n::CanonicalSampledDomain,
    ) -> Result<Option<n::Specialization>, String> {
        let info = source.info().map_err(|e| e.to_string())?;
        let analysis = source.analysis().map_err(|e| e.to_string())?;
        let Some(spec) = n::archive_shader_base_for_domain(&analysis, self.sampled_limit, domain)?
        else {
            return Ok(None);
        };
        self.project_original(source, info, spec).map(Some)
    }

    fn project_original(
        self,
        source: &n::Source,
        info: n::ProgramInfo,
        spec: n::Specialization,
    ) -> Result<n::Specialization, String> {
        let subgroup = match info.stage {
            n::Stage::Compute => self.compute_program_subgroup(info.local_size),
            n::Stage::Task | n::Stage::Mesh => self.subgroup_for(
                self.graphics_subgroups[info.stage.native_index()],
                info.local_size,
            ),
            stage => self.graphics_subgroups[stage.native_index()],
        };
        if subgroup == 0 || !subgroup.is_power_of_two() || subgroup > 128 {
            return Err(format!(
                "execution device has no valid subgroup width for {:?}",
                info.stage
            ));
        }
        self.project_native(source, spec, subgroup, self.sampled_limit)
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
            canonical_vertex_inputs: self.canonical_vertex_inputs,
        }
        .project(source, spec)
        .map_err(|e| e.to_string())
    }
}
