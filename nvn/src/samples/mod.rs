//! Precise occlusion counts stay in query slots until an actual observer,
//! query-slot reuse or bounded maintenance needs their sum.
mod issue;
pub(crate) mod query;
mod recording;
use crate::{Device, Error, PhysicalSlice, Recorder, commands::Op, context::Context};
use ash::vk;
pub(crate) use issue::Ledger;
use query::{Query, Slots};
pub(crate) use recording::{Effects, Recording};
use std::sync::{Arc, Mutex};

pub(crate) const BATCH_QUERIES: usize = 4096;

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
    slots: Mutex<Slots>,
    engine: Arc<crate::timestamp::Engine>,
}

impl Device {
    pub fn sample_counter(&mut self) -> Result<Option<Samples>, Error> {
        let ctx = self.context().clone();
        if ctx.caps.core.occlusion_query_precise == 0 {
            return Ok(None);
        }
        let pool = self.pool(8, false)?;
        let inner = Inner {
            ctx: ctx.clone(),
            words: pool.slice(0, 8)?,
            slots: Default::default(),
            engine: self.report_engine()?,
        };
        let init = self.compile(|r| r.clear_physical(&inner.words, 0))?;
        self.submit(&[init])?;
        Ok(Some(Samples(Arc::new(inner))))
    }
}

impl Samples {
    pub(crate) fn engine(&self) -> &Arc<crate::timestamp::Engine> {
        &self.0.engine
    }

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
