use super::region::SCRATCH;
use crate::{
    Error,
    allocation::{Buffer, Span},
    context::Context,
};
use ash::vk;
use native_vk::graphics::{DeviceShaderStage, TILED_ALIAS_SPIRV, create_device_compute};
use std::sync::Arc;

pub(crate) struct Workspace {
    pub scratch: Arc<Buffer>,
    pipeline: Pipeline,
}

struct Pipeline {
    ctx: Arc<Context>,
    descriptors: vk::DescriptorSetLayout,
    layout: vk::PipelineLayout,
    handle: vk::Pipeline,
}

pub(super) struct Binding {
    ctx: Arc<Context>,
    pool: vk::DescriptorPool,
    set: vk::DescriptorSet,
}

impl Workspace {
    pub(super) fn new(ctx: &Arc<Context>) -> Result<Self, Error> {
        let mut p = Pipeline {
            ctx: ctx.clone(),
            descriptors: vk::DescriptorSetLayout::null(),
            layout: vk::PipelineLayout::null(),
            handle: vk::Pipeline::null(),
        };
        let d = &ctx.vk;
        let bindings = std::array::from_fn::<_, 3, _>(|i| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(i as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(64)];
        unsafe {
            p.descriptors = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )?;
            p.layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&[p.descriptors])
                    .push_constant_ranges(&push),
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

    pub(super) fn binding(&self, raw: &Span, mask: Option<&Span>) -> Result<Binding, Error> {
        let ctx = &self.pipeline.ctx;
        let d = &ctx.vk;
        let storage = vk::DescriptorType::STORAGE_BUFFER;
        let pool = unsafe {
            d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&[vk::DescriptorPoolSize::default()
                        .ty(storage)
                        .descriptor_count(3)]),
                None,
            )
        }?;
        let mut binding = Binding {
            ctx: ctx.clone(),
            pool,
            set: vk::DescriptorSet::null(),
        };
        binding.set = unsafe {
            d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(&[self.pipeline.descriptors]),
            )
        }?[0];
        let scratch = vk::DescriptorBufferInfo::default()
            .buffer(self.scratch.handle)
            .range(SCRATCH);
        let info = |s: &Span| {
            vk::DescriptorBufferInfo::default()
                .buffer(s.buffer.handle)
                .offset(s.offset)
                .range(s.len)
        };
        let infos = [info(raw), scratch, mask.map_or(scratch, info)];
        let writes = std::array::from_fn::<_, 3, _>(|i| {
            vk::WriteDescriptorSet::default()
                .dst_set(binding.set)
                .dst_binding(i as u32)
                .descriptor_type(storage)
                .buffer_info(std::slice::from_ref(&infos[i]))
        });
        unsafe { d.update_descriptor_sets(&writes, &[]) };
        Ok(binding)
    }

    pub(super) fn bind(&self, cmd: vk::CommandBuffer, b: &Binding) {
        let p = &self.pipeline;
        unsafe {
            p.ctx
                .vk
                .cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, p.handle);
            p.ctx.vk.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::COMPUTE,
                p.layout,
                0,
                &[b.set],
                &[],
            );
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

impl Drop for Binding {
    fn drop(&mut self) {
        unsafe { self.ctx.vk.destroy_descriptor_pool(self.pool, None) };
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        let d = &self.ctx.vk;
        unsafe {
            d.destroy_pipeline(self.handle, None);
            d.destroy_pipeline_layout(self.layout, None);
            d.destroy_descriptor_set_layout(self.descriptors, None);
        }
    }
}
