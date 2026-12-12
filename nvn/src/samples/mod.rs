//! The queue owns its persistent counter; the recorder owns hardware queries.
use crate::{Device, Error, PhysicalSlice, context::Context};
use std::sync::Arc;

#[derive(Clone)]
pub struct Samples(Arc<Inner>);

struct Inner {
    ctx: Arc<Context>,
    words: PhysicalSlice,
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

    pub(crate) fn valid_on(&self, ctx: &Arc<Context>) -> bool {
        Arc::ptr_eq(ctx, &self.0.ctx)
    }

    pub(crate) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
