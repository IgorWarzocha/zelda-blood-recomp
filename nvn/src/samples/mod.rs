//! Precise occlusion counts stay in query slots until an actual observer,
//! query-slot reuse or bounded maintenance needs their sum.
pub(crate) mod query;
use crate::{Device, Error, PhysicalSlice, context::Context};
use ash::vk;
use query::Slots;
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
        self.clear_physical_immediate(&inner.words, 0)?;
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
}
