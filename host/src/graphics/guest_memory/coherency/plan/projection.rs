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
    fn build_plan(self, program: &nvn::Program, role: &'static str) -> Option<(u64, Arc<Plan>)> {
        let (source, lifetime) = program.source_lifetime_key();
        let _span = platform::frame_trace::Span::begin(
            "nvn_input_plan_projection",
            format_args!("source={source} role={role}"),
        );
        let inputs = program.sealed_cpu_inputs()?;
        if !self.pools.mapping.current() {
            return None;
        }
        let pools = self.pools.geometry();
        let buffers = buffers::Buffers::new(pools.index, inputs).ok()?;
        let mut entries = self.images.entries().ok()?;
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
        plan.ok().map(|plan| (source, plan))
    }

    pub(super) fn build_batch(&self, programs: &[nvn::Program]) {
        if !self.pools.mapping.current() {
            return;
        }
        let pools = self.pools.geometry();
        let revision = pools.revision;
        for program in programs {
            if let Some(existing) = program.client_plan::<Plan>()
                && existing.requalify(revision, &self.images).is_some()
            {
                continue;
            }
            let Some(inputs) = program.sealed_cpu_inputs() else {
                continue;
            };
            if !self.pools.mapping.current() {
                break;
            }
            let (source, lifetime) = program.source_lifetime_key();
            let Ok(buffers) = buffers::Buffers::new(pools.index, inputs) else {
                continue;
            };
            let Ok(mut entries) = self.images.entries() else {
                break;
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
                && program.set_client_plan(plan)
            {
                platform::frame_trace::event(
                    "nvn_input_plan_prepared",
                    format_args!("source={source} role=submitted"),
                );
            }
        }
    }

    pub(in crate::graphics) fn finish(self, target: IssuePlan, program: &nvn::Program) {
        if let Some((source, plan)) = self.build_plan(program, "conditional") {
            let _ = program.set_client_plan(plan.clone());
            if target.0.set((source, plan)).is_ok() {
                platform::frame_trace::event(
                    "nvn_input_plan_prepared",
                    format_args!("source={source} role=conditional"),
                );
            }
        }
    }

    pub(in crate::graphics) fn finish_retained(self, program: &nvn::Program) {
        if let Some((source, plan)) = self.build_plan(program, "retained")
            && program.set_client_plan(plan)
        {
            platform::frame_trace::event(
                "nvn_input_plan_prepared",
                format_args!("source={source} role=retained"),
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
            .requalify(pools.descriptor_map_revision(), images)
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
    /// Select the exact source's immutable plan, without admitting live bytes.
    pub(super) fn select_issue_plan(
        &mut self,
        program: &nvn::Program,
        geometry: &nvn::CpuInputs,
        projected: Option<&IssuePlan>,
    ) -> Result<Arc<Plan>, BootFault> {
        if let Some(plan) =
            projected.and_then(|proof| proof.borrow(&self.pools, &self.images, program))
        {
            return Ok(plan);
        }
        if let Some(plan) = program.client_plan::<Plan>()
            && plan
                .requalify(self.pools.descriptor_map_revision(), &self.images)
                .is_some()
        {
            return Ok(plan);
        }
        self.coherence
            .plans
            .select(&self.pools, &self.images, program, geometry)
    }

    /// A CPU-true condition can lend the same structural product to the
    /// ordinary body path. Do not create an input verdict for a skipped body.
    pub(in crate::graphics) fn retain_conditional_plan(
        &mut self,
        program: &nvn::Program,
        offer: &IssuePlan,
    ) {
        if let Some(plan) = offer.borrow(&self.pools, &self.images, program)
            && !program.set_client_plan(plan.clone())
            && !program
                .client_plan::<Plan>()
                .is_some_and(|existing| Arc::ptr_eq(&existing, &plan))
        {
            self.coherence
                .plans
                .entries
                .insert(program.source_lifetime_key().0, plan);
        }
    }
}
