//! Batch only when an actual image source needs preparation or eviction.
use super::*;
use crate::native::DeviceSession;

#[derive(Default)]
pub(in crate::native::replay) struct DeferredSources {
    plans: Vec<Arc<Plan>>,
    generation: Option<Generation>,
    active: bool,
    prepared_stages: u64,
    attempts: u64,
    batches: u64,
    cancelled: u64,
    unvisited_stages: u64,
}

impl DeferredSources {
    pub(in crate::native::replay::native_shader::images) fn covers(&mut self, plan: &Plan) -> bool {
        // The refreshed stage may select a different immutable plan. Its real
        // candidate set must immediately return to ordinary canonical batching.
        if self.active
            && !self
                .plans
                .iter()
                .any(|old| std::ptr::eq(old.as_ref(), plan))
        {
            self.cancel();
        }
        self.active
    }

    fn cancel(&mut self) {
        self.plans.clear();
        self.generation = None;
        self.active = false;
        self.cancelled += 1;
    }

    pub(in crate::native::replay) fn prepared_stage(&mut self) {
        if self.generation.is_some() {
            self.prepared_stages += 1;
        }
    }

    pub(in crate::native::replay) fn clear(&mut self) {
        if self.generation.is_some() {
            self.unvisited_stages += self.prepared_stages;
        }
        self.plans.clear();
        self.generation = None;
        self.active = false;
        self.prepared_stages = 0;
    }
}

impl Executor {
    pub(in crate::native::replay::native_shader::images::cache) fn defer_native_image_sources(
        &mut self,
        runtime: &DeviceSession,
        stages: &[StageImages],
    ) -> bool {
        if !runtime.phase.recording() || self.audit.enabled() || runtime.frame_dump.is_some() {
            return false;
        }
        let mut generation = None;
        let mut count = 0;
        for stage in stages {
            let images = stage.image_plan.schedule.images();
            if images.is_empty() {
                continue;
            }
            // Only the original immutable selections can be deferred. Mutable
            // handle reads keep their existing eager source-publication order.
            let Some(validation) = &stage.image_validation else {
                return false;
            };
            if generation.is_some_and(|old| old != validation.generation) {
                return false;
            }
            generation = Some(validation.generation);
            count += images.len();
        }
        // The existing single-source path already avoids directory work.
        if count <= 1 {
            return false;
        }
        let pending = &mut self.operation_textures.deferred_images;
        pending.clear();
        pending.plans.extend(
            stages
                .iter()
                .filter(|stage| !stage.image_plan.schedule.images().is_empty())
                .map(|stage| stage.image_plan.clone()),
        );
        pending.generation = generation;
        pending.active = true;
        pending.attempts += 1;
        if pending.attempts.is_power_of_two() {
            eprintln!(
                "nvn: demand image source batches attempts={} materialized={} changed_plans_cancelled={} stages_prepared_without_directory_walk={}; immutable selections only, actual views retain live owner/source admission, cold batching precedes allocation/eviction",
                pending.attempts, pending.batches, pending.cancelled, pending.unvisited_stages,
            );
        }
        true
    }

    pub(in crate::native::replay) fn materialize_deferred_image_sources(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<bool, Error> {
        let Some(generation) = self.operation_textures.deferred_images.generation.take() else {
            return Ok(false);
        };
        // This is a cold-path eligibility check for optional batching, never a
        // source proof. Each actual consumer still resolves current authority.
        // A changed selection/mapping must not materialize an old directory.
        if generation != Generation::read(runtime)? {
            self.operation_textures.deferred_images.cancel();
            return Ok(true);
        }
        let plans = std::mem::take(&mut self.operation_textures.deferred_images.plans);
        self.operation_textures.deferred_images.batches += 1;
        let previous = std::mem::replace(&mut self.preparing_image_consumer, true);
        let result = (|| {
            let mut live = Vec::new();
            let mut ends = Vec::with_capacity(plans.len());
            for plan in &plans {
                self.append_image_preflight(runtime, plan, &mut live)?;
                ends.push(live.len());
            }
            self.prepare_texture_source_visibility(runtime, live.iter().copied())?;
            let mut start = 0;
            for end in ends {
                self.materialize_texture_candidates(runtime, &live[start..end])?;
                start = end;
            }
            Ok(())
        })();
        self.preparing_image_consumer = previous;
        self.operation_textures.deferred_images.plans = plans;
        result.map(|()| true)
    }
}
