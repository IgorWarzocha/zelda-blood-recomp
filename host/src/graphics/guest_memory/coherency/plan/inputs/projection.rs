//! Select the exact source's immutable plan, without admitting live bytes.
use super::*;

impl Resources {
    pub(in crate::graphics::guest_memory::coherency::plan) fn select_issue_plan(
        &mut self,
        device: &nvn::Device,
        program: &nvn::Program,
        projected: Option<&IssuePlan>,
    ) -> Result<Arc<Plan>, BootFault> {
        Ok(
            match projected
                .map(|proof| proof.borrow(device, &self.pools, &self.images, program))
                .transpose()?
                .flatten()
            {
                Some(plan) => plan,
                None => self
                    .coherence
                    .plans
                    .select(device, &self.pools, &self.images, program)?,
            },
        )
    }
}
