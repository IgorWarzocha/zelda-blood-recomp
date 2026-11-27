//! Select the exact source's immutable plan, without admitting live bytes.
use super::*;

impl Resources {
    pub(in crate::graphics::guest_memory::coherency::plan) fn select_issue_plan(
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
        self.coherence
            .plans
            .select(&self.pools, &self.images, program, geometry)
    }
}
