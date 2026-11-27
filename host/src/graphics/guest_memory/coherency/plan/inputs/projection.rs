//! Live CPU plane admission stays with the ordered input cursor.
use super::*;

impl Resources {
    pub(in crate::graphics::guest_memory::coherency::plan) fn plan_issue_input(
        &mut self,
        device: &nvn::Device,
        program: &nvn::Program,
        pending: &IssueInputs,
        projected: Option<&IssuePlan>,
    ) -> Result<Arc<Plan>, BootFault> {
        let plan = match projected
            .map(|proof| proof.borrow(device, &self.pools, &self.images, program))
            .transpose()?
            .flatten()
        {
            Some(plan) => plan,
            None => self
                .coherence
                .plans
                .select(device, &self.pools, &self.images, program)?,
        };
        self.coherence.authority.lock()?.check_planes(
            plan.buffers.reads.iter().map(|(pool, range)| (pool, range)),
            &plan.writes,
            &plan.images,
        )?;
        planes::check(
            &pending.raw,
            &pending.admitted.images,
            None,
            plan.buffers.reads.iter().map(|(pool, range)| (pool, range)),
            &plan.writes,
            &plan.images,
        )?;
        Ok(plan)
    }
}
