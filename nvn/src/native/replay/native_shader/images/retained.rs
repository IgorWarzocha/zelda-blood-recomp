//! Immutable sampled tables return their original binding owner on a clean receipt.
use super::*;

impl Plan {
    fn retained_key(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

impl Executor {
    pub(super) fn retained_image_preflight(
        &mut self,
        runtime: &Runtime,
        plan: &Plan,
    ) -> Result<bool, Error> {
        if !plan.retain_sampled || self.audit.enabled() {
            return Ok(false);
        }
        let retained = plan.retained.lock().unwrap_or_else(|p| p.into_inner());
        let valid = retained
            .as_ref()
            .map_or(Ok(false), |receipt| receipt.reusable(runtime))?;
        if valid {
            self.pools.ensure_healthy(runtime)?;
            self.operation_textures
                .retained_preflight
                .insert(plan.retained_key(), ());
        }
        Ok(valid)
    }

    pub(super) fn reuse_retained_image_bindings(
        &mut self,
        runtime: &Runtime,
        plan: &Plan,
    ) -> Result<Option<g::ImageBindings>, Error> {
        if !plan.retain_sampled || self.audit.enabled() {
            return Ok(None);
        }
        let retained = plan.retained.lock().unwrap_or_else(|p| p.into_inner());
        let valid = retained
            .as_ref()
            .map_or(Ok(false), |receipt| receipt.reusable(runtime))?;
        if !valid {
            return Ok(None);
        }
        self.pools.ensure_healthy(runtime)?;
        // Keep allocation residency, continuation pins and later-stage buffer
        // refresh visibility. No view, sampler or source admission is repeated.
        for &serial in plan.schedule.images() {
            self.protect_texture_view(serial);
        }
        if !retained.as_ref().unwrap().reusable(runtime)? {
            return Ok(None);
        }
        self.operation_textures
            .retained_preflight
            .remove(&plan.retained_key());
        report(true, retained.as_ref().unwrap().mapped());
        if platform::frame_trace::event_enabled("texture_table_reuse") {
            platform::frame_trace::event(
                "texture_table_reuse",
                format_args!("command={:?} serials={:?}", self.command_cursor, plan.schedule.images()),
            );
        }
        Ok(Some(
            plan.bindings
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone(),
        ))
    }

    pub(super) fn prepare_expired_image_preflight(
        &mut self,
        runtime: &Runtime,
        plan: &Plan,
    ) -> Result<(), Error> {
        if self
            .operation_textures
            .retained_preflight
            .remove(&plan.retained_key())
            .is_some()
        {
            // Another stage or an actual writer can expire the receipt after
            // preflight was skipped. Restore the original visibility route.
            self.prepare_texture_source_visibility(
                runtime,
                plan.schedule.images().iter().copied(),
            )?;
        }
        Ok(())
    }

    pub(super) fn retain_image_bindings(
        &mut self,
        runtime: &Runtime,
        plan: &Plan,
    ) -> Result<(), Error> {
        if !plan.retain_sampled {
            return Ok(());
        }
        if plan
            .retained
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map_or(Ok(false), |receipt| receipt.current(runtime))?
        {
            return Ok(());
        }
        let receipt = self.retain_texture_sources(runtime, plan.schedule.images())?;
        if receipt
            .as_ref()
            .map_or(Ok(false), |receipt| receipt.reusable(runtime))?
        {
            report(false, receipt.as_ref().unwrap().mapped());
        }
        *plan.retained.lock().unwrap_or_else(|p| p.into_inner()) = receipt;
        Ok(())
    }
}

fn report(hit: bool, mapped: bool) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static BUILT: AtomicU64 = AtomicU64::new(0);
    static REUSED: AtomicU64 = AtomicU64::new(0);
    static MAPPED_BUILT: AtomicU64 = AtomicU64::new(0);
    static MAPPED_REUSED: AtomicU64 = AtomicU64::new(0);
    let count = if hit { &REUSED } else { &BUILT }.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: immutable sampled tables retained={} reused={}; original native source owners, mutation-owned validity, no repeated view or sampler resolution",
            BUILT.load(Relaxed),
            REUSED.load(Relaxed),
        );
    }
    if mapped {
        let count = if hit { &MAPPED_REUSED } else { &MAPPED_BUILT }.fetch_add(1, Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: synchronous CPU sampled tables retained={} reused={}",
                MAPPED_BUILT.load(Relaxed),
                MAPPED_REUSED.load(Relaxed),
            );
        }
    }
}
