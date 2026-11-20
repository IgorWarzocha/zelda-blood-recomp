use super::region::SCRATCH;
use crate::{Error, allocation::Buffer, context::Context};
use ash::vk;
use native_vk::graphics::{DeviceShaderStage, TILED_ALIAS_SPIRV, create_device_compute};
use std::sync::Arc;

pub(crate) struct Workspace {
    pub scratch: Arc<Buffer>,
    pipeline: Pipeline,
}

struct Pipeline {
    ctx: Arc<Context>,
    layout: vk::PipelineLayout,
    handle: vk::Pipeline,
}

impl Workspace {
    pub(super) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let mut p = Pipeline {
            ctx: ctx.clone(),
            layout: vk::PipelineLayout::null(),
            handle: vk::Pipeline::null(),
        };
        let d = &ctx.vk;
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(88)];
        unsafe {
            p.layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push),
                None,
            )?;
        }
        let words = ash::util::read_spv(&mut std::io::Cursor::new(TILED_ALIAS_SPIRV))
            .map_err(|_| Error::Invalid("invalid native alias tiling shader"))?;
        p.handle = unsafe {
            create_device_compute(
                d,
                p.layout,
                &DeviceShaderStage {
                    stage: vk::ShaderStageFlags::COMPUTE,
                    spirv: &words,
                    specialization: &[],
                    subgroup32: false,
                    full_subgroups: false,
                },
            )
        }?;
        Ok(Self {
            scratch: Buffer::new(ctx, SCRATCH, false)?,
            pipeline: p,
        })
    }

    pub(super) fn bind(&self, cmd: vk::CommandBuffer, addresses: &[u64; 3]) {
        let p = &self.pipeline;
        let bytes: [u8; 24] = std::array::from_fn(|i| addresses[i / 8].to_le_bytes()[i % 8]);
        unsafe {
            p.ctx
                .vk
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, p.handle);
            p.ctx
                .vk
                .cmd_push_constants(cmd, p.layout, vk::ShaderStageFlags::COMPUTE, 64, &bytes);
        }
    }

    pub(super) fn dispatch(&self, cmd: vk::CommandBuffer, mut words: [u32; 16], size: u32) {
        let p = &self.pipeline;
        let max_words = p.ctx.caps.limits.max_compute_work_group_count[0].saturating_mul(64);
        let end = size.div_ceil(4);
        let mut first = 0;
        while first < end {
            let count = (end - first).min(max_words);
            words[12] = first;
            let push: [u8; 64] = std::array::from_fn(|i| words[i / 4].to_le_bytes()[i % 4]);
            unsafe {
                p.ctx
                    .vk
                    .cmd_push_constants(cmd, p.layout, vk::ShaderStageFlags::COMPUTE, 0, &push);
                p.ctx.vk.cmd_dispatch(cmd, count.div_ceil(64), 1, 1);
            }
            first += count;
        }
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let d = &self.ctx.vk;
        unsafe {
            d.destroy_pipeline(self.handle, None);
            d.destroy_pipeline_layout(self.layout, None);
        }
    }
}
