//! Compiler facts of the eventual execution device, not the preparation host.

#[derive(Clone, Copy, Debug)]
pub struct CpuPreparationTarget {
    pub dynamic_texture_offsets: bool,
    pub cooperative_matrix: bool,
    pub compute_subgroup_size: u32,
}

impl From<vk::NativeCapabilities> for CpuPreparationTarget {
    fn from(caps: vk::NativeCapabilities) -> Self {
        let subgroup32 = caps
            .subgroup32_stages
            .contains(vk::graphics::api::ShaderStageFlags::COMPUTE);
        Self {
            dynamic_texture_offsets: caps.dynamic_texture_offsets,
            cooperative_matrix: caps.cooperative_matrix,
            compute_subgroup_size: if subgroup32 { 32 } else { caps.subgroup_size },
        }
    }
}
