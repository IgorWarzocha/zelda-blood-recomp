//! Resolve real source routes before allocating a directory's destination images.
use super::*;
use crate::native::DeviceSession;
use std::collections::HashSet;

impl Executor {
    pub(in crate::native::replay) fn prepare_texture_source_visibility(
        &mut self,
        runtime: &DeviceSession,
        candidates: impl IntoIterator<Item = u64>,
    ) -> Result<(), Error> {
        if !runtime.phase.recording() || self.audit.enabled() || runtime.frame_dump.is_some() {
            // Diagnostic source capture preserves its original per-view order;
            // synchronous CPU consumers retain their explicit loan boundary.
            return Ok(());
        }
        let mut candidates = candidates.into_iter();
        let Some(first) = candidates.next() else {
            single_consumer(false);
            return Ok(());
        };
        let Some(second) = candidates.find(|&serial| serial != first) else {
            // With one destination there are no independent source prerequisites
            // to batch. Its real view admission resolves every current owner,
            // alias, mapping, counter and CPU source before allocating or using it.
            single_consumer(true);
            return Ok(());
        };
        let _trace = platform::frame_trace::Span::begin(
            "texture_source_visibility",
            format_args!("command={:?}", self.command_cursor),
        );
        let candidates = std::iter::once(first)
            .chain(std::iter::once(second))
            .chain(candidates);
        let mut seen = HashSet::new();
        let mut canonical = Vec::new();
        let mut cohort = source::Cohort::default();
        for serial in candidates {
            if !seen.insert(serial) {
                continue;
            }
            self.memory.pools.ensure_healthy(runtime)?;
            let texture = self
                .texture_definition(runtime, serial)
                .ok_or(Error::Object(serial))?;
            let geometry = texture.layout;
            let spans = texture.spans(runtime, geometry.size)?;
            runtime.counter_span_dependency(&spans)?;
            let mut search = source::AliasSource::cohort(
                &spans,
                runtime,
                self.memory.pools.source_revision(),
                &mut cohort,
            );
            if self.reuse_sampled_source_spans(runtime, serial, &mut search)? {
                continue;
            }
            if let Some(owner) = self.shared_texture_owner_after_source(
                runtime,
                serial,
                &texture,
                geometry.size,
                &mut search,
            )? {
                // Protect the actual reusable allocation before any directory
                // destination can evict it. This is not an alias binding or a
                // content proof retained across suspension; views revalidate.
                self.protect_texture(owner);
                continue;
            }
            // Planning must not transfer authority among opaque alternatives.
            // Their real view route resolves native owners when needed; only
            // conclusively CPU-backed sources enter this publication union.
            if self.memory.backings.has_overlap(&spans)
                || self.ordered_texture_source_candidate(
                    runtime,
                    serial,
                    texture.desc,
                    geometry,
                    &spans,
                )?
                || self
                    .buffer_texture_producer(runtime, serial, geometry)?
                    .is_some()
            {
                continue;
            }
            canonical.extend_from_slice(&spans);
        }
        let physical_work = cohort.work();
        drop(cohort);
        if canonical.is_empty() {
            report(seen.len(), 0, physical_work, &Ok(()));
            return Ok(());
        }
        canonical.sort_unstable_by_key(|s| (s.serial, s.offset, s.size));
        canonical.dedup_by_key(|s| (s.serial, s.offset, s.size, s.cpu_address));
        // A live buffer union requests every exact dirty intersection in ONE
        // release prefix; frozen publications use their real canonical epochs.
        // Normal view preparation revalidates routing after any renderer loan.
        let result = self.buffer_span_read_barrier(runtime, &canonical);
        report(seen.len(), canonical.len(), physical_work, &result);
        result
    }
}

fn single_consumer(present: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static EMPTY: AtomicU64 = AtomicU64::new(0);
    static SINGLE: AtomicU64 = AtomicU64::new(0);
    let count = if present { &SINGLE } else { &EMPTY }.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: direct image source admission empty={} single={}; whole-stage protection retained, ordinary live view route owns all source/alias/counter checks",
            EMPTY.load(Relaxed),
            SINGLE.load(Relaxed),
        );
    }
}

fn report(
    candidates: usize,
    canonical_spans: usize,
    physical_work: (usize, usize),
    result: &Result<(), Error>,
) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static BATCHES: AtomicU64 = AtomicU64::new(0);
    let count = BATCHES.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        let dependency = result.as_ref().err().and_then(|e| e.replay_dependency());
        eprintln!(
            "nvn: image source visibility batches={count} candidates={candidates} cpu_fallback_spans={canonical_spans} physical_sources={} gpu_copy_lineage_snapshots={} canonical_dependency={dependency:?}; physical gates shared within preflight only, per-image CPU/native proofs and view revalidation retained",
            physical_work.0, physical_work.1,
        );
    }
}
