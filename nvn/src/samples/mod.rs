//! Precise occlusion counts stay in query slots until an actual observer,
//! query-slot reuse or bounded maintenance needs their sum.
mod issue;
pub(crate) mod query;
mod recording;
mod reduction;
use crate::{Device, Error, PhysicalSlice, Recorder, commands::Op, context::Context};
use ash::vk;
pub(crate) use issue::Ledger;
use query::{Query, Slots};
pub(crate) use recording::{Effects, Recording};
pub(crate) use reduction::record as reduce;
use std::sync::{Arc, Mutex};

pub(crate) const BATCH_QUERIES: usize = 128;

#[derive(Clone, Copy)]
pub(crate) enum Boundary {
    Report,
    Reset,
}

#[derive(Clone)]
pub struct Samples(Arc<Inner>);

struct Inner {
    ctx: Arc<Context>,
    words: PhysicalSlice,
    scratch: crate::allocation::Span,
    slots: Mutex<Slots>,
    layout: vk::PipelineLayout,
    sum: vk::Pipeline,
}

impl Device {
    pub fn sample_counter(&mut self) -> Result<Option<Samples>, Error> {
        let ctx = self.context().clone();
        if ctx.caps.core.occlusion_query_precise == 0 {
            return Ok(None);
        }
        let pool = self.pool((BATCH_QUERIES as u64 + 1) * 8, false)?;
        let mut inner = Inner {
            ctx: ctx.clone(),
            words: pool.slice(0, 8)?,
            scratch: pool.slice(8, BATCH_QUERIES as u64 * 8)?.span,
            slots: Default::default(),
            sum: vk::Pipeline::null(),
            layout: vk::PipelineLayout::null(),
        };
        let push = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .size(24)];
        let code = ash::util::read_spv(&mut std::io::Cursor::new(include_bytes!("sum.comp.spv")))
            .map_err(|_| Error::Invalid("invalid sample sum shader"))?;
        unsafe {
            inner.layout = ctx.vk.create_pipeline_layout(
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
            inner.sum =
                ctx.renderer
                    .create_compute_pipeline(inner.layout, &stage, "nvn.sample_sum")?;
        }
        let init = self.compile(|r| r.clear_physical(&inner.words, 0))?;
        self.submit(&[init])?;
        Ok(Some(Samples(Arc::new(inner))))
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_pipeline(self.sum, None);
            self.ctx.vk.destroy_pipeline_layout(self.layout, None);
        }
    }
}

impl Samples {
    pub(crate) fn words(&self) -> &crate::allocation::Span {
        &self.0.words.span
    }

    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(crate) fn valid_on(&self, ctx: &Arc<Context>) -> bool {
        Arc::ptr_eq(ctx, &self.0.ctx)
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn reset(&self, r: &mut Recorder<'_>) -> Result<(), Error> {
        if !self.valid_on(r.ctx) {
            return Err(Error::WrongDevice);
        }
        r.ops
            .push(Op::SampleBoundary(self.clone(), Boundary::Reset));
        Ok(())
    }

    pub fn report(&self, r: &mut Recorder<'_>, dst: &PhysicalSlice) -> Result<(), Error> {
        if !self.valid_on(r.ctx) {
            return Err(Error::WrongDevice);
        }
        let report = r.timestamp_report(dst, false)?;
        if self.0.words.span.overlaps(&report.dst) {
            return Err(Error::Invalid("overlapping sample report destination"));
        }
        r.ops.push(Op::SampleReport(self.clone(), report));
        Ok(())
    }
}
