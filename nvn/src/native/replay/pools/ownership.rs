//! Queue capture observes the real retained shadow, never a second dirty ledger.
use super::{Error, Shadow};
use crate::native::virtual_pool::Span;
use std::sync::{Arc, Weak};

#[derive(Clone)]
pub(in crate::native) struct BufferOwner(Weak<Shadow>);

impl BufferOwner {
    pub(super) fn new(shadow: &Arc<Shadow>) -> Self {
        Self(Arc::downgrade(shadow))
    }

    pub(in crate::native) fn alive(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(in crate::native) fn owns(&self, spans: &[Span]) -> Result<bool, Error> {
        let Some(shadow) = self.0.upgrade() else {
            return Ok(false);
        };
        if !spans
            .iter()
            .any(|span| super::shadow::overlaps(&shadow.span, span))
        {
            return Ok(false);
        }
        Ok(shadow.pending_epoch(spans)?.is_some())
    }
}
