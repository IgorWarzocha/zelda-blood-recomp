//! Stable token layouts shared by retained native tapes and draw spans.
use super::{DrawKind, Shape, Stats, abi};
use crate::Error;
use ash::vk;
use std::{
    ffi::c_void,
    sync::{Arc, atomic::Ordering::Relaxed},
};

pub(super) struct Layout {
    pub shape: Shape,
    pub explicit: bool,
    pub handle: u64,
    pub api: abi::Api,
    pub device: native_vk::graphics::RetainedDevice,
    pub stats: Arc<Stats>,
}
#[derive(Clone, Copy)]
pub(super) struct Execution {
    pub indirect: [u64; 2],
    pub scratch: [u64; 2],
}
impl Layout {
    pub fn new(
        device: &native_vk::graphics::RetainedDevice,
        api: abi::Api,
        shape: &Shape,
        explicit: bool,
        stats: &Arc<Stats>,
    ) -> Result<Arc<Self>, Error> {
        let range = vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::ALL)
            .offset(0)
            .size(shape.push_bytes);
        let index_mode = 1u32;
        let mut tokens = Vec::with_capacity(shape.vertex_bindings.len() + 3);
        tokens.push(abi::Token {
            s_type: abi::tag(7),
            p_next: std::ptr::null(),
            kind: 1_000_135_000,
            data: (&range as *const vk::PushConstantRange).cast(),
            offset: 0,
        });
        let mut offset = shape.push_bytes;
        for binding in &shape.vertex_bindings {
            tokens.push(abi::Token {
                s_type: abi::tag(7),
                p_next: std::ptr::null(),
                kind: 4,
                data: (binding as *const u32).cast(),
                offset,
            });
            offset += 16;
        }
        if shape.kind == DrawKind::Indexed {
            tokens.push(abi::Token {
                s_type: abi::tag(7),
                p_next: std::ptr::null(),
                kind: 3,
                data: (&index_mode as *const u32).cast(),
                offset,
            });
            offset += 16;
        }
        tokens.push(abi::Token {
            s_type: abi::tag(7),
            p_next: std::ptr::null(),
            kind: match shape.kind {
                DrawKind::Direct => 6,
                DrawKind::Indexed => 5,
                DrawKind::Mesh => 1_000_328_000,
            },
            data: std::ptr::null(),
            offset,
        });
        let info = abi::LayoutInfo {
            s_type: abi::tag(6),
            p_next: std::ptr::null(),
            flags: u32::from(explicit), // EXPLICIT_PREPROCESS_BIT_EXT
            stages: shape.stages,
            stride: shape.stride(),
            pipeline_layout: vk::PipelineLayout::null(),
            token_count: tokens.len() as u32,
            tokens: tokens.as_ptr(),
        };
        let mut handle = 0;
        let result = unsafe {
            (api.create)(
                device.device().handle(),
                &info,
                std::ptr::null(),
                &mut handle,
            )
        };
        if result != vk::Result::SUCCESS {
            return Err(Error::Vulkan(result));
        }
        stats.layouts.fetch_add(1, Relaxed);
        Ok(Arc::new(Self {
            shape: shape.clone(),
            explicit,
            handle,
            api,
            device: device.clone(),
            stats: stats.clone(),
        }))
    }
    pub(super) fn requirements(
        &self,
        executable: vk::Pipeline,
        count: u32,
    ) -> vk::MemoryRequirements {
        let pipeline_info = abi::PipelineInfo::new(executable);
        let info = abi::RequirementsInfo {
            s_type: abi::tag(2),
            p_next: (&pipeline_info as *const abi::PipelineInfo).cast::<c_void>(),
            execution_set: 0,
            layout: self.handle,
            max_sequences: count,
            max_draw_count: 1,
        };
        let mut requirements = vk::MemoryRequirements2::default();
        unsafe { (self.api.requirements)(self.device.device().handle(), &info, &mut requirements) };
        requirements.memory_requirements
    }

    pub(super) fn record_execution(
        &self,
        command: vk::CommandBuffer,
        preprocess: Option<vk::CommandBuffer>,
        executable: vk::Pipeline,
        range: Execution,
        count: u32,
    ) {
        assert_eq!(self.explicit, preprocess.is_some());
        let pipeline_info = abi::PipelineInfo::new(executable);
        let info = abi::CommandsInfo {
            s_type: abi::tag(4),
            p_next: (&pipeline_info as *const abi::PipelineInfo).cast(),
            stages: self.shape.stages,
            execution_set: 0,
            layout: self.handle,
            indirect_address: range.indirect[0],
            indirect_size: range.indirect[1],
            preprocess_address: range.scratch[0],
            preprocess_size: range.scratch[1],
            max_sequences: count,
            sequence_count_address: 0,
            max_draw_count: 1,
        };
        // An explicit companion samples the matching execution state. Gated
        // actions keep implicit preprocessing at their original conditional cut.
        unsafe {
            if let Some(preprocess) = preprocess {
                (self.api.preprocess)(preprocess, &info, command);
            }
            (self.api.execute)(command, u32::from(self.explicit), &info);
        }
        self.stats.recorded.fetch_add(1, Relaxed);
        self.stats.sequences.fetch_add(u64::from(count), Relaxed);
    }
}

impl Drop for Layout {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.device.device().handle(), self.handle, std::ptr::null()) };
    }
}
