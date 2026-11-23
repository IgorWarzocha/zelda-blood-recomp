//! Stable token layouts and exclusive returned slots retain the physical execution shape.
use super::{
    DrawKind, Shape, Stats, abi,
    storage::{RECORD_OFFSET, Storage},
};
use crate::{Error, Pipeline, context::Context};
use ash::vk;
use std::{
    ffi::c_void,
    sync::{Arc, Mutex, Weak, atomic::Ordering::Relaxed},
};

mod pool;

const MAX_IDLE_BYTES: u64 = 64 << 20;

pub(super) struct Layout {
    pub shape: Shape,
    pub explicit: bool,
    pub handle: u64,
    pub api: abi::Api,
    pub device: native_vk::graphics::RetainedDevice,
    pub conditional: Option<ash::ext::conditional_rendering::Device>,
    pub stats: Arc<Stats>,
    slots: Mutex<pool::Pool>,
}
pub(super) struct Slot {
    // Native commands must die before the argument/preprocess addresses they name.
    pub native: Option<Box<dyn std::any::Any + Send + Sync>>,
    pub native_bytes: u64,
    pub stream: Storage,
    pub scratch: Option<Storage>,
    pub capacity: u32,
    pub previous: Vec<u8>,
    pub previous_count: u32,
    pub pipeline: Weak<crate::pipeline::Installed>,
}

#[derive(Clone, Copy)]
pub(super) struct Execution {
    pub indirect: [u64; 2],
    pub scratch: [u64; 2],
    pub count_address: u64,
    pub capacity: u32,
}
impl Slot {
    pub fn bytes(&self) -> u64 {
        self.stream.size.saturating_mul(2)
            + self.scratch.as_ref().map_or(0, |s| s.size)
            + self.native_bytes
    }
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
            conditional: device.caps.conditional_rendering.then(|| {
                ash::ext::conditional_rendering::Device::new(device.instance(), device.device())
            }),
            stats: stats.clone(),
            slots: Default::default(),
        }))
    }
    pub fn lease(
        &self,
        pipeline: &Pipeline,
        count: u32,
        prefer: impl Fn(&dyn std::any::Any) -> bool,
    ) -> Result<Slot, Error> {
        let (retired, reused) = {
            let mut slots = self.slots.lock().unwrap();
            let retired = slots.prune_one();
            if let Some(retired) = &retired {
                self.stats.idle_bytes.fetch_sub(retired.bytes, Relaxed);
            }
            let reused = slots.take(pipeline, count, prefer, self.stats.idle_bytes.load(Relaxed));
            if let Some(slot) = &reused {
                self.stats.idle_bytes.fetch_sub(slot.bytes(), Relaxed);
            }
            (retired, reused)
        };
        // Native primary, buffer and allocation destruction cannot hold the
        // layout selection lock or block a different physical return.
        drop(retired);
        if let Some(slot) = reused {
            self.stats.reused.fetch_add(1, Relaxed);
            return Ok(slot);
        }
        let ctx: &Arc<Context> = &pipeline.0.ctx;
        let caps = ctx
            .caps
            .generated_commands
            .expect("enabled generated layout");
        let capacity = count
            .checked_next_power_of_two()
            .unwrap_or(count)
            .min(caps.max_sequences);
        let executable = pipeline
            .executable()?
            .ok_or(Error::Invalid("uninstalled generated pipeline"))?;
        let required = self.requirements(executable, capacity);
        let stream = Storage::new(
            ctx,
            RECORD_OFFSET as u64 + u64::from(capacity) * u64::from(self.shape.stride()),
            None,
        )?;
        let scratch = if required.size == 0 {
            None
        } else {
            Some(Storage::new(ctx, required.size, Some(required))?)
        };
        self.stats.allocated.fetch_add(1, Relaxed);
        Ok(Slot {
            native: None,
            native_bytes: 0,
            stream,
            scratch,
            capacity,
            previous: Vec::new(),
            previous_count: 0,
            pipeline: Arc::downgrade(&pipeline.0),
        })
    }

    pub(super) fn requirements(
        &self,
        executable: vk::Pipeline,
        capacity: u32,
    ) -> vk::MemoryRequirements {
        let pipeline_info = abi::PipelineInfo::new(executable);
        let info = abi::RequirementsInfo {
            s_type: abi::tag(2),
            p_next: (&pipeline_info as *const abi::PipelineInfo).cast::<c_void>(),
            execution_set: 0,
            layout: self.handle,
            max_sequences: capacity,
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
            max_sequences: range.capacity,
            sequence_count_address: range.count_address,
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
    pub fn recycle(&self, slot: Slot) {
        let bytes = slot.bytes();
        let admitted = self
            .stats
            .idle_bytes
            .fetch_update(Relaxed, Relaxed, |current| {
                current
                    .checked_add(bytes)
                    .filter(|next| *next <= MAX_IDLE_BYTES)
            })
            .is_ok();
        if admitted {
            self.slots.lock().unwrap().insert(slot);
        } else {
            self.stats.evicted.fetch_add(1, Relaxed);
        }
    }
}
impl Drop for Layout {
    fn drop(&mut self) {
        let slots = std::mem::take(self.slots.get_mut().unwrap());
        self.stats.idle_bytes.fetch_sub(slots.bytes(), Relaxed);
        drop(slots);
        unsafe { (self.api.destroy)(self.device.device().handle(), self.handle, std::ptr::null()) };
    }
}
