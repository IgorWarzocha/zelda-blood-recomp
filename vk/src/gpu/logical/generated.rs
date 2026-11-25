//! EXT generated-command enablement, qualified independently of optional pipeline switching.
use crate::graphics::GeneratedCommandsCaps;
use ash::vk;
use std::ffi::c_void;
pub(super) const NAME: &std::ffi::CStr = c"VK_EXT_device_generated_commands";

#[repr(C)]
pub(super) struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    device_generated_commands: vk::Bool32,
    dynamic_generated_pipeline_layout: vk::Bool32,
}
impl Default for Features {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: std::ptr::null_mut(),
            device_generated_commands: 0,
            dynamic_generated_pipeline_layout: 0,
        }
    }
}
use ash::vk::TaggedStructure;
unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_572_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}

#[repr(C)]
struct Properties {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    max_indirect_pipeline_count: u32,
    max_indirect_shader_object_count: u32,
    max_indirect_sequence_count: u32,
    max_indirect_commands_token_count: u32,
    max_indirect_commands_token_offset: u32,
    max_indirect_commands_indirect_stride: u32,
    supported_indirect_commands_input_modes: u32,
    supported_indirect_commands_shader_stages: vk::ShaderStageFlags,
    supported_indirect_commands_shader_stages_pipeline_binding: vk::ShaderStageFlags,
    supported_indirect_commands_shader_stages_shader_binding: vk::ShaderStageFlags,
    device_generated_commands_transform_feedback: vk::Bool32,
    device_generated_commands_multi_draw_indirect_count: vk::Bool32,
}
impl Default for Properties {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            ..unsafe { std::mem::zeroed() }
        }
    }
}
unsafe impl vk::TaggedStructure for Properties {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_572_001);
}
unsafe impl vk::ExtendsPhysicalDeviceProperties2 for Properties {}

pub(super) fn query(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    available: bool,
) -> (Features, Option<GeneratedCommandsCaps>) {
    let mut feature = Features::default();
    let mut properties = Properties::default();
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut device = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut properties)
        .push_next(&mut driver);
    if available {
        unsafe {
            instance.get_physical_device_features2(
                physical,
                &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut feature),
            );
            instance.get_physical_device_properties2(physical, &mut device);
        }
    }
    let physical_properties = device.properties;
    let required = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
    let enabled = available
        && feature.device_generated_commands != 0
        && properties
            .supported_indirect_commands_shader_stages
            .contains(required)
        && properties.max_indirect_sequence_count > 1
        && properties.max_indirect_commands_token_count >= 2;
    feature.p_next = std::ptr::null_mut();
    feature.device_generated_commands = enabled.into();
    feature.dynamic_generated_pipeline_layout = 0;
    let mut stages = properties.supported_indirect_commands_shader_stages;
    if enabled
        && stages.contains(vk::ShaderStageFlags::TASK_EXT)
        && driver.driver_id == vk::DriverId::MESA_RADV
        && physical_properties.device_id == 0x7550 // Navi 48
        && physical_properties.driver_version == vk::make_api_version(0, 26, 2, 5)
    {
        // First-Load watchdog in RADV's generated task/mesh ACE stream.
        // Ordinary mesh draws preserve the same shader and guest operands.
        stages &= !vk::ShaderStageFlags::TASK_EXT;
        eprintln!(
            "vk: declining generated task-stage draws on Navi 48 RADV 26.2.5; ordered native mesh draws retain the task stage"
        );
    }
    let caps = enabled.then_some(GeneratedCommandsCaps {
        stages,
        max_sequences: properties.max_indirect_sequence_count,
        max_tokens: properties.max_indirect_commands_token_count,
        max_token_offset: properties.max_indirect_commands_token_offset,
        max_stride: properties.max_indirect_commands_indirect_stride,
        vulkan_index_buffer: properties.supported_indirect_commands_input_modes & 1 != 0,
        multi_draw_indirect_count: properties.device_generated_commands_multi_draw_indirect_count
            != 0,
    });
    eprintln!(
        "vk: descriptor-heap generated draw regions enabled={enabled} caps={caps:?}; unsupported layouts keep ordered native draws"
    );
    (feature, caps)
}
