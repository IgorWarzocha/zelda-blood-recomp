//! The EXT DGC subset missing from ash 0.38, matching Vulkan registry revision 1.
use ash::vk;
use std::ffi::c_void;
pub(super) const fn tag(offset: i32) -> vk::StructureType {
    vk::StructureType::from_raw(1_000_572_000 + offset)
}
#[repr(C)]
pub(super) struct Token {
    pub s_type: vk::StructureType,
    pub p_next: *const c_void,
    pub kind: i32,
    pub data: *const c_void,
    pub offset: u32,
}
#[repr(C)]
pub(super) struct LayoutInfo {
    pub s_type: vk::StructureType,
    pub p_next: *const c_void,
    pub flags: u32,
    pub stages: vk::ShaderStageFlags,
    pub stride: u32,
    pub pipeline_layout: vk::PipelineLayout,
    pub token_count: u32,
    pub tokens: *const Token,
}
#[repr(C)]
pub(super) struct RequirementsInfo {
    pub s_type: vk::StructureType,
    pub p_next: *const c_void,
    pub execution_set: u64,
    pub layout: u64,
    pub max_sequences: u32,
    pub max_draw_count: u32,
}
#[repr(C)]
pub(super) struct PipelineInfo {
    pub s_type: vk::StructureType,
    pub p_next: *mut c_void,
    pub pipeline: vk::Pipeline,
}
impl PipelineInfo {
    pub fn new(pipeline: vk::Pipeline) -> Self {
        Self {
            s_type: tag(13),
            p_next: std::ptr::null_mut(),
            pipeline,
        }
    }
}
#[repr(C)]
pub(super) struct CommandsInfo {
    pub s_type: vk::StructureType,
    pub p_next: *const c_void,
    pub stages: vk::ShaderStageFlags,
    pub execution_set: u64,
    pub layout: u64,
    pub indirect_address: u64,
    pub indirect_size: u64,
    pub preprocess_address: u64,
    pub preprocess_size: u64,
    pub max_sequences: u32,
    pub sequence_count_address: u64,
    pub max_draw_count: u32,
}
type Create = unsafe extern "system" fn(
    vk::Device,
    *const LayoutInfo,
    *const vk::AllocationCallbacks<'_>,
    *mut u64,
) -> vk::Result;
type Destroy = unsafe extern "system" fn(vk::Device, u64, *const vk::AllocationCallbacks<'_>);
type Requirements = unsafe extern "system" fn(
    vk::Device,
    *const RequirementsInfo,
    *mut vk::MemoryRequirements2<'_>,
);
type Execute = unsafe extern "system" fn(vk::CommandBuffer, vk::Bool32, *const CommandsInfo);
type Preprocess =
    unsafe extern "system" fn(vk::CommandBuffer, *const CommandsInfo, vk::CommandBuffer);
#[derive(Clone, Copy)]
pub(super) struct Api {
    pub create: Create,
    pub destroy: Destroy,
    pub requirements: Requirements,
    pub execute: Execute,
    pub preprocess: Preprocess,
}
impl Api {
    pub(super) fn load(instance: &ash::Instance, device: &ash::Device) -> Option<Self> {
        macro_rules! load {
            ($name:literal, $ty:ty) => {{
                let pointer =
                    unsafe { instance.get_device_proc_addr(device.handle(), $name.as_ptr()) }?;
                unsafe { std::mem::transmute::<unsafe extern "system" fn(), $ty>(pointer) }
            }};
        }
        Some(Self {
            create: load!(c"vkCreateIndirectCommandsLayoutEXT", Create),
            destroy: load!(c"vkDestroyIndirectCommandsLayoutEXT", Destroy),
            requirements: load!(c"vkGetGeneratedCommandsMemoryRequirementsEXT", Requirements),
            execute: load!(c"vkCmdExecuteGeneratedCommandsEXT", Execute),
            preprocess: load!(c"vkCmdPreprocessGeneratedCommandsEXT", Preprocess),
        })
    }
}
