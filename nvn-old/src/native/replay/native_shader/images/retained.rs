//! A live storage/texel row does not force its sampled neighbors to re-admit.
use super::*;
use crate::native::DeviceSession;
use crate::native::{fast_map::FastMap, replay::textures::SourceReceipt};
use std::borrow::Cow;

#[derive(Clone, Default)]
pub(super) struct Rows {
    pub(super) bindings: g::ImageBindings,
    proofs: FastMap<usize, Arc<SourceReceipt>>,
}

impl Rows {
    fn current(&self, runtime: &DeviceSession, row: usize) -> bool {
        self.proofs
            .get(&row)
            .is_some_and(|proof| proof.current(runtime))
    }

    pub(super) fn remember(current: &mut Arc<Self>, row: usize, proof: Option<Arc<SourceReceipt>>) {
        if let Some(proof) = proof {
            Arc::make_mut(current).proofs.insert(row, proof);
        } else if current.proofs.contains_key(&row) {
            Arc::make_mut(current).proofs.remove(&row);
        }
    }
}

impl Plan {
    pub(super) fn rows(&self) -> Arc<Rows> {
        self.retained
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub(super) fn publish_rows(&self, rows: Arc<Rows>) {
        *self.retained.lock().unwrap_or_else(|p| p.into_inner()) = rows;
    }

    fn retained_key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

impl Executor {
    pub(super) fn retained_image_sources_enabled(&self, runtime: &DeviceSession) -> bool {
        runtime.phase.recording() && !self.audit.enabled() && runtime.frame_dump.is_none()
    }

    pub(super) fn live_image_source_candidates<'a>(
        &self,
        runtime: &DeviceSession,
        plan: &'a Plan,
        previous: &Rows,
    ) -> Result<Cow<'a, [u64]>, Error> {
        let candidates = plan.schedule.images();
        if previous.proofs.is_empty() || !self.retained_image_sources_enabled(runtime) {
            return Ok(Cow::Borrowed(candidates));
        }
        runtime.image_table_sources_healthy()?;
        self.memory.pools.ensure_healthy(runtime)?;
        let is_live = |serial| {
            let rows = plan.schedule.sample_rows(serial);
            rows.is_empty()
                || !self.retained_texture_source_available(serial)
                || rows.iter().any(|&row| !previous.current(runtime, row))
        };
        let Some(first_ready) = candidates.iter().position(|&serial| !is_live(serial)) else {
            return Ok(Cow::Borrowed(candidates));
        };
        if first_ready == 0 && candidates.len() == 1 {
            return Ok(Cow::Borrowed(&[]));
        }
        let mut live = candidates[..first_ready].to_vec();
        live.extend(
            candidates[first_ready + 1..]
                .iter()
                .copied()
                .filter(|&serial| is_live(serial)),
        );
        Ok(Cow::Owned(live))
    }

    pub(super) fn append_image_preflight(
        &mut self,
        runtime: &DeviceSession,
        plan: &Plan,
        live: &mut Vec<u64>,
    ) -> Result<(), Error> {
        let unresolved = self.live_image_source_candidates(runtime, plan, &plan.rows())?;
        live.extend_from_slice(&unresolved);
        if unresolved.len() != plan.schedule.images().len() {
            self.operation_textures
                .retained_preflight
                .insert(plan.retained_key(), unresolved.into_owned());
        }
        Ok(())
    }

    pub(super) fn expired_image_preflight(&mut self, plan: &Plan, live: &[u64]) -> bool {
        self.operation_textures
            .retained_preflight
            .remove(&plan.retained_key())
            .is_some_and(|old| live.iter().any(|serial| !old.contains(serial)))
    }

    pub(super) fn close_complete_image_table(
        &mut self,
        runtime: &DeviceSession,
        plan: &Plan,
        previous: &Rows,
    ) -> Option<Used> {
        let mut used = Used::default();
        for &serial in plan.schedule.images() {
            self.protect_texture_view(serial);
            for &row in plan.schedule.sample_rows(serial) {
                let proof = previous.proofs.get(&row)?;
                if !proof.current(runtime) {
                    return None;
                }
                used.take(proof);
            }
            let first = plan.schedule.sample_rows(serial)[0];
            self.keep_retained_sampled_source(serial, &previous.proofs[&first]);
        }
        Some(used)
    }

    pub(super) fn use_retained_image_row(
        &mut self,
        runtime: &DeviceSession,
        previous: &Rows,
        row: usize,
        serial: u64,
        used: &mut Used,
    ) -> bool {
        let Some(proof) = previous.proofs.get(&row) else {
            return false;
        };
        if !proof.current(runtime) || !self.retained_texture_source_available(serial) {
            return false;
        }
        // Protection is still required by continuation residency, alias
        // selection, and the later-stage buffer-copy refresh of sampled views.
        self.protect_texture_view(serial);
        if !proof.current(runtime) {
            return false;
        }
        used.take(proof);
        self.keep_retained_sampled_source(serial, proof);
        true
    }

    pub(super) fn keep_retained_sampled_source(&mut self, serial: u64, proof: &Arc<SourceReceipt>) {
        self.operation_textures
            .retained_sampled_sources
            .insert(serial, proof.clone());
    }
}

#[derive(Default)]
pub(super) struct Used {
    rows: u64,
    mapped: u64,
    device_native: u64,
}

impl Used {
    fn take(&mut self, proof: &SourceReceipt) {
        self.rows += 1;
        self.mapped += u64::from(proof.mapped());
        self.device_native += u64::from(proof.device_native());
    }

    pub(super) fn report(&self, live: u64, sources_excluded: usize, same_binding_owner: bool) {
        if self.rows == 0 {
            return;
        }
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static STAGES: AtomicU64 = AtomicU64::new(0);
        static MIXED: AtomicU64 = AtomicU64::new(0);
        static ROWS: AtomicU64 = AtomicU64::new(0);
        static DEVICE_NATIVE: AtomicU64 = AtomicU64::new(0);
        static MAPPED: AtomicU64 = AtomicU64::new(0);
        static SOURCES_EXCLUDED: AtomicU64 = AtomicU64::new(0);
        static ORIGINAL_OWNER: AtomicU64 = AtomicU64::new(0);
        ROWS.fetch_add(self.rows, Relaxed);
        MAPPED.fetch_add(self.mapped, Relaxed);
        DEVICE_NATIVE.fetch_add(self.device_native, Relaxed);
        MIXED.fetch_add(u64::from(live != 0), Relaxed);
        SOURCES_EXCLUDED.fetch_add(sources_excluded as u64, Relaxed);
        ORIGINAL_OWNER.fetch_add(u64::from(same_binding_owner), Relaxed);
        let stages = STAGES.fetch_add(1, Relaxed) + 1;
        if stages.is_power_of_two() {
            eprintln!(
                "nvn: retained native sampled rows stages={stages} mixed={} rows={} mapped={} device_native={} source_candidates_excluded={} original_binding_owner={}; ordinary Vulkan validation and live storage/texel admission remain",
                MIXED.load(Relaxed),
                ROWS.load(Relaxed),
                MAPPED.load(Relaxed),
                DEVICE_NATIVE.load(Relaxed),
                SOURCES_EXCLUDED.load(Relaxed),
                ORIGINAL_OWNER.load(Relaxed),
            );
        }
    }
}
