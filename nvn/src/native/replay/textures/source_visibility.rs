//! Resolve real source routes before allocating a directory's destination images.
use super::*;
use std::collections::HashSet;

impl Executor {
    pub(in crate::native::replay) fn prepare_texture_source_visibility(
        &mut self,
        runtime: &Runtime,
        candidates: impl IntoIterator<Item = u64>,
    ) -> Result<(), Error> {
        if !runtime.replay_recording || self.audit.enabled() || runtime.frame_dump.is_some() {
            // Diagnostic source capture preserves its original per-view order;
            // synchronous CPU consumers retain their explicit loan boundary.
            return Ok(());
        }
        let mut seen = HashSet::new();
        let mut canonical = Vec::new();
        for serial in candidates {
            if !seen.insert(serial) {
                continue;
            }
            let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
            let geometry = layout::layout(&texture.desc).map_err(texture_error)?;
            if self.shared_texture_owner(runtime, serial)?.is_some()
                || self.reuse_sampled_source(runtime, serial, geometry.size)?
            {
                continue;
            }
            // Preserve actual image/alias and buffer-to-image routes. A broad
            // catalogue is residency metadata, not a demand for CPU publication.
            self.prepare_texture_residency(runtime, serial, geometry.size)?;
            self.refresh_mapped_owner(runtime, serial)?;
            let dirty = self
                .textures
                .get(&serial)
                .is_some_and(|t| t.resident.as_ref().is_some_and(|r| !r.dirty.is_empty()));
            if dirty
                || self
                    .buffer_texture_producer(runtime, serial, geometry)?
                    .is_some()
            {
                continue;
            }
            canonical.extend(runtime.gpu_spans(texture.storage, geometry.size)?);
        }
        if canonical.is_empty() {
            return Ok(());
        }
        canonical.sort_unstable_by_key(|s| (s.serial, s.offset, s.size));
        canonical.dedup_by_key(|s| (s.serial, s.offset, s.size, s.cpu_address));
        // A live buffer union requests every exact dirty intersection in ONE
        // release prefix; frozen publications use their real canonical epochs.
        // Normal view preparation revalidates routing after any renderer loan.
        let result = self.buffer_span_read_barrier(runtime, &canonical);
        report(seen.len(), canonical.len(), &result);
        result
    }
}

fn report(candidates: usize, canonical_spans: usize, result: &Result<(), Error>) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static BATCHES: AtomicU64 = AtomicU64::new(0);
    let count = BATCHES.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        let dependency = result.as_ref().err().and_then(|e| e.replay_dependency());
        eprintln!(
            "nvn: image source visibility batches={count} candidates={candidates} cpu_fallback_spans={canonical_spans} canonical_dependency={dependency:?}; real source routes before native destination allocations, view proofs revalidated after resume"
        );
    }
}
