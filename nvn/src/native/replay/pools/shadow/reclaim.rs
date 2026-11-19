//! Unowned comparison pages are a cache, not permanent backing-pool storage.
use super::{Error, Shadow, union};
use crate::native::replay::Executor;

#[derive(Default)]
struct Released {
    bytes: u64,
    pages: u64,
    retained: u64,
    protected: u64,
}

impl Shadow {
    fn reclaim_unowned_pages(&self, requested: u64) -> Result<Released, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut protected: Vec<_> = state
            .writers
            .authority
            .ranges(super::writer_ledger::Plane::Owned)
            .as_slice()
            .iter()
            .cloned()
            .chain(
                state
                    .publications
                    .values()
                    .map(|publication| publication.range.clone()),
            )
            .chain(state.seeded_inputs.iter().map(|seed| seed.range.clone()))
            .chain(state.gpu_inputs.iter().cloned())
            .chain(state.queued_inputs.ranges().iter().cloned())
            .chain(state.touched.as_slice().iter().cloned())
            .collect();
        union(&mut protected);
        let mut result = Released::default();
        let mut released = Vec::new();
        let mut cursor = 0;
        state.pages.retain(|&offset, baseline| {
            let bytes = baseline.canonical.capacity() as u64 + baseline.gpu.capacity() as u64;
            while cursor < protected.len() && protected[cursor].end <= offset {
                cursor += 1;
            }
            let owned = protected
                .get(cursor)
                .is_some_and(|range| range.start < offset + baseline.canonical.len());
            if owned {
                result.protected += bytes;
            }
            if owned || result.bytes >= requested {
                result.retained += bytes;
                true
            } else {
                // No live writer or input can consume this comparison state.
                // A later touch takes the ordinary missing-page path: acquire
                // current canonical bytes/proof and initialize before use.
                // Native storage and already-recorded uploads stay owned.
                result.bytes += bytes;
                result.pages += 1;
                released.push(offset..offset + baseline.canonical.len());
                false
            }
        });
        if !released.is_empty() {
            state.comparison_reclaims = state
                .comparison_reclaims
                .checked_add(1)
                .ok_or(Error::Argument)?;
        }
        for range in &released {
            state.page_index.remove(range);
            state.physical_inputs.invalidate(range);
        }
        // Without the comparison page a later prologue initializes from CPU
        // canonical bytes, so this buffer's old residency is no longer reusable.
        state.resident.remove(&released);
        Ok(result)
    }
}

impl Executor {
    pub(in crate::native::replay) fn reclaim_buffer_baselines(
        &self,
        requested: u64,
    ) -> Result<u64, Error> {
        if requested == 0 {
            return Ok(0);
        }
        let mut result = Released::default();
        let mut visited = 0;
        for pool in self.memory.pools.values() {
            let released = pool
                .shadow
                .reclaim_unowned_pages(requested.saturating_sub(result.bytes))?;
            visited += 1;
            result.bytes += released.bytes;
            result.pages += released.pages;
            result.retained += released.retained;
            result.protected += released.protected;
            if result.bytes >= requested {
                break;
            }
        }
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static REQUESTS: AtomicU64 = AtomicU64::new(0);
        static RELEASED: AtomicU64 = AtomicU64::new(0);
        RELEASED.fetch_add(result.bytes, Relaxed);
        let n = REQUESTS.fetch_add(1, Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: buffer baseline reclamation requests={n} requested_bytes={requested} released_payload_bytes={} released_pages={} total_released_payload_bytes={} visited_pools={visited} visited_retained_payload_bytes={} visited_protected_payload_bytes={}; CPU comparison copies only, queued owners and native buffers retained; payload release is not measured RSS release",
                result.bytes,
                result.pages,
                RELEASED.load(Relaxed),
                result.retained,
                result.protected,
            );
        }
        Ok(result.bytes)
    }
}
