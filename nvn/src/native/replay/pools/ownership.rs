//! Queue capture observes the real retained shadow, never a second dirty ledger.
use super::{Error, Shadow};
use crate::native::virtual_pool::Span;
use std::sync::{Arc, Weak};

#[derive(Clone)]
pub(in crate::native) struct BufferOwner(Weak<Shadow>);

impl BufferOwner {
    pub(in crate::native) fn capture_generation(
        &self,
        runtime: &crate::native::Runtime,
        pools: &[crate::native::virtual_pool::PoolInfo],
    ) -> Result<Option<(u64, Arc<super::GpuGeneration>)>, Error> {
        let Some(shadow) = self.0.upgrade() else {
            return Ok(None);
        };
        if pools
            .binary_search_by_key(&shadow.span.serial, |pool| pool.serial)
            .is_err()
        {
            return Ok(None);
        }
        shadow
            .capture_generation(runtime)
            .map(|generation| generation.map(|generation| (shadow.span.serial, generation)))
    }

    pub(super) fn new(shadow: &Arc<Shadow>) -> Self {
        Self(Arc::downgrade(shadow))
    }

    pub(in crate::native) fn alive(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(in crate::native) fn cpu_ranges(&self) -> Result<Vec<(u64, u64)>, Error> {
        let Some(shadow) = self.0.upgrade() else {
            return Ok(Vec::new());
        };
        let Some(base) = shadow.span.cpu_address else {
            return Ok(Vec::new());
        };
        Ok(shadow
            .owned_capture_ranges(&[shadow.span])?
            .into_iter()
            .map(|range| (base + range.start, base + range.end))
            .collect())
    }

    pub(in crate::native) fn has_cpu_writer(&self, range: (u64, u64)) -> Result<bool, Error> {
        self.owns_cpu_ranges(&[range])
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

    pub(in crate::native) fn owns_cpu_ranges(&self, ranges: &[(u64, u64)]) -> Result<bool, Error> {
        let Some(shadow) = self.0.upgrade() else {
            return Ok(false);
        };
        shadow.ensure_healthy()?;
        let Some(base) = shadow.span.cpu_address else {
            return Ok(false);
        };
        let end = base.checked_add(shadow.span.size).ok_or(Error::Argument)?;
        let spans: Vec<_> = ranges
            .iter()
            .filter_map(|&(start, limit)| {
                let lo = base.max(start);
                let hi = end.min(limit);
                (lo < hi).then(|| Span {
                    offset: shadow.span.offset + (lo - base),
                    size: hi - lo,
                    cpu_address: Some(lo),
                    ..shadow.span
                })
            })
            .collect();
        // The retained owner is authoritative even after its mapping or ordinary
        // epoch retires. Unrelated owners need no Shadow lock at all.
        Ok(!spans.is_empty() && shadow.pending_epoch(&spans)?.is_some())
    }
}
