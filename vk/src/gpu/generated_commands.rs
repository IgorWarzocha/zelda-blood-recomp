//! The fixed-pipeline EXT DGC subset absent from ash's 1.3.281 registry.
use super::{adapter::Adapter, instance::Loaded};
use crate::Error;
use ash::vk;
use std::{
    ffi::{CStr, c_void},
    ptr,
    sync::Mutex,
};

pub(super) const NAME: &CStr = c"VK_EXT_device_generated_commands";
const EXT: i32 = 1_000_572_000;
const PUSH_DATA: i32 = 1_000_135_000;
const DRAW_INDEXED: i32 = 5;
const DRAW: i32 = 6;
pub(super) const PREPROCESS_USAGE: vk::BufferUsageFlags2KHR =
    vk::BufferUsageFlags2KHR::from_raw(1 << 31);
pub(super) const ROOT_BYTES: u32 = 64;
pub(super) const STAGES: vk::ShaderStageFlags = vk::ShaderStageFlags::from_raw(
    vk::ShaderStageFlags::VERTEX.as_raw() | vk::ShaderStageFlags::FRAGMENT.as_raw(),
);

pub(super) const fn stride(indexed: bool) -> u32 {
    if indexed { 88 } else { 80 }
}

#[repr(C)]
pub(super) struct Features {
    s_type: vk::StructureType,
    next: *mut c_void,
    generated: vk::Bool32,
    dynamic_layout: vk::Bool32,
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}

#[repr(C)]
struct Properties {
    s_type: vk::StructureType,
    next: *mut c_void,
    pipelines: u32,
    shaders: u32,
    sequences: u32,
    tokens: u32,
    token_offset: u32,
    stride: u32,
    input_modes: u32,
    stages: vk::ShaderStageFlags,
    pipeline_stages: vk::ShaderStageFlags,
    object_stages: vk::ShaderStageFlags,
    transform_feedback: vk::Bool32,
    multi_draw_count: vk::Bool32,
}
unsafe impl vk::ExtendsPhysicalDeviceProperties2 for Properties {}

pub(super) struct Configuration {
    pub features: Features,
    capacity: usize,
}
impl Configuration {
    pub(super) fn query(loaded: &Loaded, adapter: &Adapter) -> Option<Self> {
        let mut features = Features {
            s_type: vk::StructureType::from_raw(EXT),
            next: ptr::null_mut(),
            generated: 0,
            dynamic_layout: 0,
        };
        let mut properties = Properties {
            s_type: vk::StructureType::from_raw(EXT + 1),
            next: ptr::null_mut(),
            pipelines: 0,
            shaders: 0,
            sequences: 0,
            tokens: 0,
            token_offset: 0,
            stride: 0,
            input_modes: 0,
            stages: vk::ShaderStageFlags::empty(),
            pipeline_stages: vk::ShaderStageFlags::empty(),
            object_stages: vk::ShaderStageFlags::empty(),
            transform_feedback: 0,
            multi_draw_count: 0,
        };
        unsafe {
            loaded.instance().get_physical_device_features2(
                adapter.physical,
                &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut features),
            );
            loaded.instance().get_physical_device_properties2(
                adapter.physical,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut properties),
            );
        }
        features.dynamic_layout = 0;
        (features.generated != 0
            && properties.stages.contains(STAGES)
            && properties.sequences >= 2
            && properties.tokens >= 2
            && properties.token_offset >= ROOT_BYTES
            && properties.stride >= stride(true))
        .then_some(Self {
            features,
            // Bound the cost of first-demand preparation and amortize the
            // native recorder without widening a replay/attention slice.
            capacity: (properties.sequences as usize).min(128),
        })
    }
}

// VkIndirectCommandsLayoutEXT is a non-dispatchable handle. Execution sets
// are not used; their handles stay null.
type Layout = u64;

#[repr(C)]
struct Token {
    s_type: vk::StructureType,
    next: *const c_void,
    kind: i32,
    data: *const vk::PushConstantRange,
    offset: u32,
}
#[repr(C)]
struct LayoutInfo {
    s_type: vk::StructureType,
    next: *const c_void,
    flags: u32,
    stages: vk::ShaderStageFlags,
    stride: u32,
    pipeline_layout: vk::PipelineLayout,
    count: u32,
    tokens: *const Token,
}
#[repr(C)]
struct PipelineInfo {
    s_type: vk::StructureType,
    next: *const c_void,
    pipeline: vk::Pipeline,
}
#[repr(C)]
struct MemoryInfo {
    s_type: vk::StructureType,
    next: *const PipelineInfo,
    execution_set: u64,
    layout: Layout,
    max_sequences: u32,
    max_draw_count: u32,
}
#[repr(C)]
struct ExecuteInfo {
    s_type: vk::StructureType,
    next: *const PipelineInfo,
    stages: vk::ShaderStageFlags,
    execution_set: u64,
    layout: Layout,
    indirect_address: vk::DeviceAddress,
    indirect_size: vk::DeviceSize,
    preprocess_address: vk::DeviceAddress,
    preprocess_size: vk::DeviceSize,
    max_sequences: u32,
    sequence_count_address: vk::DeviceAddress,
    max_draw_count: u32,
}

type Create = unsafe extern "system" fn(
    vk::Device,
    *const LayoutInfo,
    *const vk::AllocationCallbacks<'_>,
    *mut Layout,
) -> vk::Result;
type Destroy = unsafe extern "system" fn(vk::Device, Layout, *const vk::AllocationCallbacks<'_>);
type Requirements =
    unsafe extern "system" fn(vk::Device, *const MemoryInfo, *mut vk::MemoryRequirements2<'_>);
type Execute = unsafe extern "system" fn(vk::CommandBuffer, vk::Bool32, *const ExecuteInfo);

pub(super) struct Device {
    capacity: usize,
    layouts: Mutex<[Layout; 4]>,
    create: Create,
    destroy: Destroy,
    requirements: Requirements,
    execute: Execute,
}

#[derive(Clone, Copy)]
pub(super) struct Program {
    layout: Layout,
    pipeline: vk::Pipeline,
    stages: vk::ShaderStageFlags,
    rows: u32,
}

impl Device {
    pub(super) fn load(
        loaded: &Loaded,
        device: &ash::Device,
        config: &Configuration,
    ) -> Result<Self, Error> {
        macro_rules! proc {
            ($name:literal, $kind:ty) => {{
                let raw = unsafe {
                    loaded
                        .instance()
                        .get_device_proc_addr(device.handle(), $name.as_ptr())
                }
                .ok_or(Error::Device)?;
                unsafe { std::mem::transmute::<unsafe extern "system" fn(), $kind>(raw) }
            }};
        }
        Ok(Self {
            capacity: config.capacity,
            layouts: Mutex::default(),
            create: proc!(c"vkCreateIndirectCommandsLayoutEXT", Create),
            destroy: proc!(c"vkDestroyIndirectCommandsLayoutEXT", Destroy),
            requirements: proc!(c"vkGetGeneratedCommandsMemoryRequirementsEXT", Requirements),
            execute: proc!(c"vkCmdExecuteGeneratedCommandsEXT", Execute),
        })
    }

    pub(super) fn capacity(&self) -> usize {
        self.capacity
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        let mut layouts = self.layouts.lock().unwrap_or_else(|p| p.into_inner());
        for layout in layouts.iter_mut().filter(|l| **l != 0) {
            unsafe { (self.destroy)(device.handle(), *layout, ptr::null()) };
            *layout = 0;
        }
    }

    pub(super) fn program(
        &self,
        device: &ash::Device,
        pipeline: vk::Pipeline,
        stages: vk::ShaderStageFlags,
        indexed: bool,
        rows: u32,
    ) -> Result<(Program, vk::MemoryRequirements), Error> {
        let index =
            usize::from(indexed) + 2 * usize::from(stages.contains(vk::ShaderStageFlags::FRAGMENT));
        let mut layouts = self.layouts.lock().unwrap_or_else(|p| p.into_inner());
        let layout = &mut layouts[index];
        if *layout == 0 {
            let range = vk::PushConstantRange::default()
                .stage_flags(vk::ShaderStageFlags::ALL)
                .offset(0)
                .size(ROOT_BYTES);
            let tokens = [
                Token {
                    s_type: vk::StructureType::from_raw(EXT + 7),
                    next: ptr::null(),
                    kind: PUSH_DATA,
                    data: &range,
                    offset: 0,
                },
                Token {
                    s_type: vk::StructureType::from_raw(EXT + 7),
                    next: ptr::null(),
                    kind: if indexed { DRAW_INDEXED } else { DRAW },
                    data: ptr::null(),
                    offset: ROOT_BYTES,
                },
            ];
            let info = LayoutInfo {
                s_type: vk::StructureType::from_raw(EXT + 6),
                next: ptr::null(),
                flags: 0, // Ordered sequences, implicit preprocessing.
                stages,
                stride: stride(indexed),
                pipeline_layout: vk::PipelineLayout::null(),
                count: tokens.len() as u32,
                tokens: tokens.as_ptr(),
            };
            let result = unsafe { (self.create)(device.handle(), &info, ptr::null(), layout) };
            if result != vk::Result::SUCCESS {
                eprintln!("vk.draw_stream: indirect layout creation failed: {result:?}");
                return Err(Error::Device);
            }
        }
        let program = Program {
            layout: *layout,
            pipeline,
            stages,
            rows,
        };
        drop(layouts);
        let pipeline = program.pipeline_info();
        let info = MemoryInfo {
            s_type: vk::StructureType::from_raw(EXT + 2),
            next: &pipeline,
            execution_set: 0,
            layout: program.layout,
            max_sequences: rows,
            max_draw_count: 0, // Ignored without a *_COUNT token.
        };
        let mut requirements = vk::MemoryRequirements2::default();
        unsafe { (self.requirements)(device.handle(), &info, &mut requirements) };
        Ok((program, requirements.memory_requirements))
    }

    pub(super) unsafe fn record(
        &self,
        command: vk::CommandBuffer,
        program: Program,
        indirect: (vk::DeviceAddress, vk::DeviceSize),
        scratch: (vk::DeviceAddress, vk::DeviceSize),
    ) {
        let pipeline = program.pipeline_info();
        let info = ExecuteInfo {
            s_type: vk::StructureType::from_raw(EXT + 4),
            next: &pipeline,
            stages: program.stages,
            execution_set: 0,
            layout: program.layout,
            indirect_address: indirect.0,
            indirect_size: indirect.1,
            preprocess_address: scratch.0,
            preprocess_size: scratch.1,
            max_sequences: program.rows,
            sequence_count_address: 0,
            max_draw_count: 0,
        };
        unsafe { (self.execute)(command, vk::FALSE, &info) };
    }
}

impl Program {
    fn pipeline_info(self) -> PipelineInfo {
        PipelineInfo {
            s_type: vk::StructureType::from_raw(EXT + 13),
            next: ptr::null(),
            pipeline: self.pipeline,
        }
    }
}
