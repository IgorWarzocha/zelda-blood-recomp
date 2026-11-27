//! Seal original immutable input geometry with the native source result.
//! Nothing here reads guest bytes, admits writers or observes a predicate.
use super::*;
use crate::graphics::guest_memory::pool::ReadPools;
use std::sync::OnceLock;

#[derive(Clone, Default)]
pub(in crate::graphics) struct IssuePlan(Arc<OnceLock<(u64, Arc<Plan>)>>);

pub(in crate::graphics) struct PlanProjection {
    pools: ReadPools,
    images: residency::Registry,
}

impl PlanProjection {
    pub(in crate::graphics::guest_memory) fn new(
        pools: ReadPools,
        images: residency::Registry,
    ) -> Self {
        Self { pools, images }
    }

    /// The caller holds a short current metadata read lease. Snapshot
    /// revocation may precede that loan, so it cannot renew old pool facts.
    pub(in crate::graphics) fn finish(self, target: IssuePlan, program: &nvn::Program) {
        if !program.has_predicate_source_shape() {
            return;
        }
        let (source, lifetime) = program.source_lifetime_key();
        let _span = platform::frame_trace::Span::begin(
            "nvn_input_plan_projection",
            format_args!("source={source} role=conditional"),
        );
        let Some(inputs) = program.sealed_cpu_inputs() else {
            return;
        };
        if !self.pools.mapping.current() {
            return;
        }
        let pools = self.pools.geometry();
        let Ok(buffers) = buffers::Buffers::new(pools.index, program, inputs, pools.revision)
        else {
            return;
        };
        let Some(mut entries) = self.images.try_entries() else {
            return;
        };
        let epoch = self.images.install_epoch();
        let plan = Plan::build(
            pools,
            &mut entries,
            program,
            Arc::new(buffers),
            lifetime,
            epoch,
        );
        drop(entries);
        if let Ok(plan) = plan
            && target.0.set((source, plan)).is_ok()
        {
            platform::frame_trace::event(
                "nvn_input_plan_prepared",
                format_args!("source={source} role=conditional"),
            );
        }
    }
}

impl IssuePlan {
    pub(super) fn borrow(
        &self,
        pools: &Pools,
        images: &residency::Registry,
        program: &nvn::Program,
    ) -> Option<Arc<Plan>> {
        let source = program.source_lifetime_key().0;
        let Some((_, plan)) = self.0.get().filter(|(id, _)| *id == source) else {
            return None;
        };
        if plan
            .requalify(pools.descriptor_map_revision(), images.install_epoch())
            .is_none()
        {
            return None;
        }
        platform::frame_trace::event(
            "nvn_input_plan_detached",
            format_args!("source={source} rows={}", plan.buffers.reads.len()),
        );
        Some(plan.clone())
    }
}

impl Resources {
    /// A CPU-true condition can lend the same structural product to the
    /// ordinary body path. Do not create an input verdict for a skipped body.
    pub(in crate::graphics) fn retain_conditional_plan(
        &mut self,
        program: &nvn::Program,
        offer: &IssuePlan,
    ) {
        if let Some(plan) = offer.borrow(&self.pools, &self.images, program) {
            self.coherence
                .plans
                .entries
                .insert(program.source_lifetime_key().0, plan);
        }
    }
}
