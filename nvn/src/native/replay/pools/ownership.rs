//! Queue capture observes the real retained shadow, never a second dirty ledger.
use super::{Error, Shadow};
use crate::native::virtual_pool::Span;
use std::sync::{Arc, Weak};

#[derive(Clone)]
pub(in crate::native) struct BufferOwner(Weak<Shadow>);

pub(in crate::native) struct GenerationCut {
    pub serial: u64,
    pub gpu: Option<Arc<super::GpuGeneration>>,
    pub cpu_owned: Vec<(u64, u64)>,
}

impl BufferOwner {
    pub(in crate::native) fn try_shared_cpu_copy(
        owners: &[Self],
        memory: &Arc<std::sync::Mutex<::memory::AddressSpace>>,
        dst: u64,
        src: u64,
        size: usize,
        pending_epoch: bool,
    ) -> Result<Result<bool, ::memory::Error>, Error> {
        let mut shadows: Vec<_> = owners
            .iter()
            .filter_map(|owner| owner.0.upgrade())
            .collect();
        // Several aliases may name the same owner. Acquire distinct Shadows
        // in one stable order before the existing Shadow -> AddressSpace loan.
        shadows.sort_unstable_by_key(|shadow| Arc::as_ptr(shadow));
        shadows.dedup_by(|a, b| Arc::ptr_eq(a, b));
        Shadow::try_shared_cpu_copy(&shadows, memory, dst, src, size, pending_epoch)
    }

    pub(in crate::native) fn capture_generation(
        &self,
        runtime: &crate::native::Runtime,
        pools: &[crate::native::virtual_pool::PoolInfo],
    ) -> Result<Option<GenerationCut>, Error> {
        let Some(shadow) = self.0.upgrade() else {
            return Ok(None);
        };
        if pools
            .binary_search_by_key(&shadow.span.serial, |pool| pool.serial)
            .is_err()
        {
            return Ok(None);
        }
        shadow.capture_generation(runtime).map(Some)
    }

    pub(super) fn new(shadow: &Arc<Shadow>) -> Self {
        Self(Arc::downgrade(shadow))
    }

    pub(in crate::native) fn alive(&self) -> bool {
        self.0.strong_count() != 0
    }

    pub(in crate::native) fn has_cpu_writer(&self, range: (u64, u64)) -> Result<bool, Error> {
        self.owns_cpu_ranges(&[range])
    }

    pub(in crate::native) fn cpu_generation_exclusions(
        &self,
        spans: &[Span],
    ) -> Result<Vec<std::ops::Range<u64>>, Error> {
        match self.0.upgrade() {
            Some(shadow) => shadow.owned_capture_ranges(spans),
            None => Ok(Vec::new()),
        }
    }

    /// Candidate selection already matched this Shadow's immutable backing.
    pub(in crate::native) fn has_pending_writer(&self, spans: &[Span]) -> Result<bool, Error> {
        let Some(shadow) = self.0.upgrade() else {
            return Ok(false);
        };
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
