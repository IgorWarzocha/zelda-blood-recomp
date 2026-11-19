//! Host contract for the translator's F16 cooperative-matrix lowering.
use super::{adapter::Adapter, instance::Loaded};
use ash::vk;

pub(super) fn compatible(
    loaded: &Loaded,
    adapter: &Adapter,
    f12: &vk::PhysicalDeviceVulkan12Features<'_>,
    f13: &vk::PhysicalDeviceVulkan13Features<'_>,
) -> bool {
    unsafe {
        compatible_device(
            loaded.entry(),
            loaded.instance(),
            adapter.physical,
            f12,
            f13,
        )
    }
}

/// Checks the hardware tile, arithmetic and subgroup contract shared by both devices.
///
/// # Safety
/// The instance belongs to `entry`, `physical` is one of its devices, and its
/// KHR cooperative matrix extension and feature have already been queried.
pub unsafe fn compatible_device(
    entry: &ash::Entry,
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    f12: &vk::PhysicalDeviceVulkan12Features<'_>,
    f13: &vk::PhysicalDeviceVulkan13Features<'_>,
) -> bool {
    if f12.shader_float16 == 0
        || f12.vulkan_memory_model == 0
        || f12.vulkan_memory_model_device_scope == 0
        || f13.subgroup_size_control == 0
        || f13.compute_full_subgroups == 0
    {
        return false;
    }
    let mut p12 = vk::PhysicalDeviceVulkan12Properties::default();
    let mut p13 = vk::PhysicalDeviceVulkan13Properties::default();
    let mut matrix = vk::PhysicalDeviceCooperativeMatrixPropertiesKHR::default();
    let mut properties = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut p12)
        .push_next(&mut p13)
        .push_next(&mut matrix);
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    if p12.shader_denorm_preserve_float16 == 0
        || p12.shader_rounding_mode_rte_float16 == 0
        || p13.min_subgroup_size > 32
        || p13.max_subgroup_size < 32
        || !p13
            .required_subgroup_size_stages
            .contains(vk::ShaderStageFlags::COMPUTE)
        || !matrix
            .cooperative_matrix_supported_stages
            .contains(vk::ShaderStageFlags::COMPUTE)
    {
        return false;
    }
    let extension = ash::khr::cooperative_matrix::Instance::new(entry, instance);
    let Ok(tiles) =
        (unsafe { extension.get_physical_device_cooperative_matrix_properties(physical) })
    else {
        return false;
    };
    tiles.iter().any(|tile| {
        tile.scope == vk::ScopeKHR::SUBGROUP
            && tile.m_size == 16
            && tile.n_size == 16
            && tile.k_size == 16
            && tile.a_type == vk::ComponentTypeKHR::FLOAT16
            && tile.b_type == vk::ComponentTypeKHR::FLOAT16
            && tile.c_type == vk::ComponentTypeKHR::FLOAT16
            && tile.result_type == vk::ComponentTypeKHR::FLOAT16
            && tile.saturating_accumulation == 0
    })
}
