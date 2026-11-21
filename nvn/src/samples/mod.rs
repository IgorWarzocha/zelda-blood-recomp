//! Precise occlusion deltas for original guest draws on one logical queue.
use crate::{Device, Error, PhysicalSlice, Recorder, context::Context};
use ash::vk;
use std::sync::Arc;
use vk::{AccessFlags2 as A, PipelineStageFlags2 as P};

#[derive(Clone)]
pub struct Samples(Arc<Inner>);

struct Inner {
    ctx: Arc<Context>,
    words: PhysicalSlice,
    pool: vk::QueryPool,
    layout: vk::PipelineLayout,
    sum: vk::Pipeline,
}

impl Device {
    pub fn sample_counter(&mut self) -> Result<Option<Samples>, Error> {
        let ctx = self.context().clone();
        if ctx.caps.core.occlusion_query_precise == 0 {
            return Ok(None);
        }
        let words = self.pool(16, false)?.slice(0, 16)?;
        let mut i = Inner {
            ctx: ctx.clone(),
            words,
            pool: vk::QueryPool::null(),
            sum: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
        };
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(8)];
        let code = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!("sum.comp.spv")))
            .map_err(|_| Error::Invalid("invalid sample sum shader"))?;
        unsafe {
            i.pool = ctx.vk.create_query_pool(
                &vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::OCCLUSION)
                    .query_count(1),
                None,
            )?;
            i.layout = ctx.vk.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default().push_constant_ranges(&push),
                None,
            )?;
            let stage = native_vk::graphics::DeviceShaderStage {
                stage: vk::ShaderStageFlags::COMPUTE,
                spirv: &code,
                specialization: &[],
                subgroup32: false,
                full_subgroups: false,
            };
            i.sum = native_vk::graphics::create_device_compute(&ctx.vk, i.layout, &stage)?;
        }
        let init = self.compile(|r| r.clear_physical(&i.words, 0))?;
        self.submit(&[init])?;
        Ok(Some(Samples(Arc::new(i))))
    }
}
impl Drop for Inner {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_pipeline(self.sum, None);
            self.ctx.vk.destroy_pipeline_layout(self.layout, None);
            self.ctx.vk.destroy_query_pool(self.pool, None);
        }
    }
}
impl Samples {
    pub(crate) fn valid_on(&self, ctx: &Arc<Context>) -> bool {
        Arc::ptr_eq(ctx, &self.0.ctx)
    }
    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    fn barrier(&self, cmd: vk::CommandBuffer, src: P, src_access: A, dst: P, dst_access: A) {
        let i = &self.0;
        let barrier = [vk::BufferMemoryBarrier2::default()
            .buffer(i.words.span.buffer.handle)
            .offset(0)
            .size(16)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .src_stage_mask(src)
            .src_access_mask(src_access)
            .dst_stage_mask(dst)
            .dst_access_mask(dst_access)];
        unsafe {
            i.ctx.vk.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().buffer_memory_barriers(&barrier),
            );
        }
    }
    pub(crate) fn begin(&self, cmd: vk::CommandBuffer) {
        let i = &self.0;
        unsafe {
            i.ctx.vk.cmd_reset_query_pool(cmd, i.pool, 0, 1);
            i.ctx
                .vk
                .cmd_begin_query(cmd, i.pool, 0, vk::QueryControlFlags::PRECISE);
        }
    }
    pub(crate) fn end(&self, cmd: vk::CommandBuffer) {
        let i = &self.0;
        let d = &i.ctx.vk;
        unsafe {
            d.cmd_end_query(cmd, i.pool, 0);
            self.barrier(
                cmd,
                P::ALL_COMMANDS,
                A::MEMORY_READ | A::MEMORY_WRITE,
                P::ALL_TRANSFER,
                A::TRANSFER_WRITE,
            );
            d.cmd_copy_query_pool_results(
                cmd,
                i.pool,
                0,
                1,
                i.words.span.buffer.handle,
                8,
                8,
                vk::QueryResultFlags::TYPE_64 | vk::QueryResultFlags::WAIT,
            );
            self.barrier(
                cmd,
                P::ALL_COMMANDS,
                A::MEMORY_READ | A::MEMORY_WRITE,
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::COMPUTE, i.sum);
            d.cmd_push_constants(
                cmd,
                i.layout,
                vk::ShaderStageFlags::COMPUTE,
                0,
                &i.words.address().to_ne_bytes(),
            );
            d.cmd_dispatch(cmd, 1, 1, 1);
            self.barrier(
                cmd,
                P::COMPUTE_SHADER,
                A::SHADER_STORAGE_READ | A::SHADER_STORAGE_WRITE,
                P::ALL_COMMANDS,
                A::MEMORY_READ | A::MEMORY_WRITE,
            );
        }
    }
    pub fn reset(&self, r: &mut Recorder<'_>) -> Result<(), Error> {
        r.clear_physical(&self.0.words.slice(0, 8)?, 0)
    }
    pub fn report(&self, r: &mut Recorder<'_>, dst: &PhysicalSlice) -> Result<(), Error> {
        r.report_timestamp(dst, false)?;
        r.copy_physical(&self.0.words, dst, 8)
    }
}
