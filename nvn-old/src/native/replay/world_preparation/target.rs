//! Compiler facts of the eventual execution device, not the preparation host.

#[derive(Clone, Copy, Debug)]
pub struct CpuPreparationTarget {
    pub native_exact: bool,
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub compute_subgroup_size: u32,
}

impl CpuPreparationTarget {
    pub(super) fn route(self) -> &'static str {
        if self.native_exact {
            "native"
        } else {
            "legacy"
        }
    }

    pub(super) fn original_specialization(
        self,
        source: &shader::native::Source,
        fault: Option<[u8; 32]>,
    ) -> Result<shader::native::Specialization, String> {
        self.compute_specialization(source, Default::default(), fault)
    }

    pub(super) fn compute_specialization(
        self,
        source: &shader::native::Source,
        mut spec: shader::native::Specialization,
        fault: Option<[u8; 32]>,
    ) -> Result<shader::native::Specialization, String> {
        if self.native_exact {
            return self.project_native(source, spec, self.compute_subgroup_size, 0);
        }
        spec.subgroup_size = self.compute_subgroup_size;
        spec.cooperative_matrix = self.cooperative_matrix;
        spec.preserved_float16 = self.preserved_float16;
        spec.denorm_flush_32 = self.denorm_flush_32;
        spec.dynamic_texture_offsets = self.dynamic_texture_offsets;
        spec.fault_capture = fault == Some(source.identity());
        Ok(spec)
    }

    pub(super) fn project_native(
        self,
        source: &shader::native::Source,
        spec: shader::native::Specialization,
        subgroup_size: u32,
        sampled_limit: u32,
    ) -> Result<shader::native::Specialization, String> {
        shader::native::NativeDeviceSpecialization {
            sampled_limit,
            subgroup_size,
            cooperative_matrix: self.cooperative_matrix,
            preserved_float16: self.preserved_float16,
            denorm_flush_32: self.denorm_flush_32,
            dynamic_texture_offsets: self.dynamic_texture_offsets,
        }
        .project(source, spec)
        .map_err(|e| e.to_string())
    }

    pub(super) fn source_specialization(self) -> shader::native::Specialization {
        shader::native::Specialization {
            dynamic_texture_offsets: self.dynamic_texture_offsets,
            cooperative_matrix: self.cooperative_matrix,
            preserved_float16: self.preserved_float16,
            denorm_flush_32: self.denorm_flush_32,
            subgroup_size: self.compute_subgroup_size,
            ..Default::default()
        }
    }
}

impl From<vk::NativeCapabilities> for CpuPreparationTarget {
    fn from(caps: vk::NativeCapabilities) -> Self {
        let subgroup32 = caps
            .subgroup32_stages
            .contains(vk::graphics::api::ShaderStageFlags::COMPUTE);
        Self {
            native_exact: false,
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
            cooperative_matrix: caps.cooperative_matrix,
            preserved_float16: caps.preserved_float16,
            denorm_flush_32: caps.denorm_flush_32,
            compute_subgroup_size: if subgroup32 { 32 } else { caps.subgroup_size },
        }
    }
}
