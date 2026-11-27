//! Missing Ash 0.38 bindings for the Vulkan FP8 cooperative-matrix features.
//! ABI from Vulkan headers (VK_EXT_shader_float8, VK_NV_cooperative_matrix2).
use ash::vk::{self, TaggedStructure};
use std::ffi::c_void;

#[repr(C)]
pub struct Float8 {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub shader_float8: vk::Bool32,
    pub cooperative_matrix: vk::Bool32,
}

impl Default for Float8 {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: std::ptr::null_mut(),
            shader_float8: 0,
            cooperative_matrix: 0,
        }
    }
}

unsafe impl TaggedStructure for Float8 {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1000567000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Float8 {}
unsafe impl vk::ExtendsDeviceCreateInfo for Float8 {}

#[repr(C)]
pub struct CooperativeMatrix2 {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    workgroup_scope: vk::Bool32,
    flexible_dimensions: vk::Bool32,
    reductions: vk::Bool32,
    pub conversions: vk::Bool32,
    per_element_operations: vk::Bool32,
    tensor_addressing: vk::Bool32,
    block_loads: vk::Bool32,
}

impl Default for CooperativeMatrix2 {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: std::ptr::null_mut(),
            workgroup_scope: 0,
            flexible_dimensions: 0,
            reductions: 0,
            conversions: 0,
            per_element_operations: 0,
            tensor_addressing: 0,
            block_loads: 0,
        }
    }
}

unsafe impl TaggedStructure for CooperativeMatrix2 {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1000593000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for CooperativeMatrix2 {}
unsafe impl vk::ExtendsDeviceCreateInfo for CooperativeMatrix2 {}

const _: () = assert!(std::mem::size_of::<Float8>() == 24);
const _: () = assert!(std::mem::size_of::<CooperativeMatrix2>() == 48);
