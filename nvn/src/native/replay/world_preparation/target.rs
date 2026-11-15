//! Compiler facts of the eventual execution device, not the preparation host.

#[derive(Clone, Copy, Debug)]
pub struct CpuPreparationTarget {
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub compute_subgroup_size: u32,
}

impl CpuPreparationTarget {
    pub(super) fn original_specialization(
        self,
        source: &shader::native::Source,
        fault: Option<[u8; 32]>,
    ) -> shader::native::Specialization {
        let mut spec = self.source_specialization();
        spec.fault_capture = fault == Some(source.identity());
        spec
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
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
            cooperative_matrix: caps.cooperative_matrix,
            preserved_float16: caps.preserved_float16,
            denorm_flush_32: caps.denorm_flush_32,
            compute_subgroup_size: if subgroup32 { 32 } else { caps.subgroup_size },
        }
    }
}
