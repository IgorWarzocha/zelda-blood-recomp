//! A gate owns optional CPU input preparation at its original byte cut. The
//! ordinary submission still owns guards, alias transitions and completion.
use super::*;

/// A single-use admission in Ready's original SDK-owner interval. Ready must
/// submit or discard it before lending that owner to another guest operation.
pub(in crate::graphics) struct PredicateInputs {
    pub(super) original: nvn::Program,
    pub(super) plan: Arc<Plan>,
    pub(super) staged: staging::Captured,
}

impl Resources {
    pub(in crate::graphics) fn qualify_gpu_gated_draw(
        &mut self,
        device: &nvn::Device,
        space: &SharedSpace,
        program: &nvn::Program,
    ) -> Result<(nvn::PredicateDraw, PredicateInputs), &'static str> {
        let draw = program.predicate_draw(device)?;
        if self.has_pending_image_import(program) {
            return Err("guarded-image-import");
        }
        let plan = self
            .coherence
            .plans
            .select(&self.pools, &self.images, program)
            .map_err(|_| "alias-plan")?;
        // A possibly skipped action cannot establish first CPU authority.
        // Exact existing raw-backed coverage keeps its guarded backing owner;
        // future publication still waits for this actual writer's verdict.
        if !plan.images.is_empty() {
            return Err("converted-cpu-write");
        }
        if !plan.writes.is_empty()
            && !self.coherence.authority.lock().is_ok_and(|state| {
                plan.writes
                    .iter()
                    .all(|write| state.raw.covers(&write.range, &Backing(write.pool.clone())))
            })
        {
            return Err("new-cpu-authority");
        }
        if !self.aliases.preserves_gated_writes(&plan.aliases) {
            return Err("image-authority");
        }
        // Converted GPU bytes cannot be captured from canonical RAM. The
        // ordinary alias path owns those transfers; an unavailable CPU capture
        // must remain a conditional dependency, not an unconditional fault.
        self.coherence
            .authority
            .lock()
            .map_err(|_| "cpu-input-authority")?
            .check_planes(
                plan.reads.iter().map(|(p, r)| (p, r)),
                &plan.writes,
                &plan.images,
            )
            .map_err(|_| "cpu-image-plane")?;
        // This is optional preparation at the original conditional point. Keep
        // its exact CPU-owned holes, original source epochs and backing owners.
        // Failure takes the old CPU condition path; it is not a body fault until
        // that branch is actually reached. Successful bytes are never read again
        // for this body, so a later mapping change cannot expose a skipped fault.
        let mut staged = Staging::new(device);
        if !plan.reads.is_empty() {
            let mut memory = locked_space(space).map_err(|_| "cpu-input-capture")?;
            let mut observation = memory.cpu_write_observation();
            for (pool, range) in &plan.reads {
                self.coherence
                    .capture(
                        &mut memory,
                        pool,
                        range.clone(),
                        false,
                        &mut observation,
                        &mut staged,
                    )
                    .map_err(|_| "cpu-input-capture")?;
            }
        }
        Ok((
            draw,
            PredicateInputs {
                original: program.clone(),
                plan,
                staged: staged.finish(),
            },
        ))
    }
}
