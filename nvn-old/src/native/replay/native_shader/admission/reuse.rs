//! Reuse seeded inputs after the current consumer's ordinary ownership gates.
use super::*;
use crate::native::DeviceSession;

impl Admitted {
    pub(super) fn reuse(
        &mut self,
        executor: &mut Executor,
        runtime: &DeviceSession,
        delta: u64,
        size: u64,
        sources: &mut sources::Sources,
    ) -> Result<Reuse, Error> {
        let mut timing =
            super::super::super::phase_profile::Span::begin("native-input-reuse", "dependencies");
        timing.resource(self.binding.0, size);
        executor.memory.pools.ensure_healthy(runtime)?;
        if self.mapping != runtime.pool_catalog()?.mapping_generation() {
            return Ok(Reuse::Miss);
        }
        let Some(pool) = executor.memory.pools.by_id(self.binding.0) else {
            return Ok(Reuse::Miss);
        };
        let shadow = pool.shadow.clone();
        let offset = self.binding.1.checked_add(delta).ok_or(Error::Argument)?;
        let span = Span {
            offset,
            size,
            cpu_address: self
                .span
                .cpu_address
                .map(|address| address.checked_add(delta).ok_or(Error::Argument))
                .transpose()?,
            ..self.span
        };
        if self.inputs.mixed() {
            // Reject known changed inputs before repeating the ordinary gates
            // on the fresh path. Check again afterward: image handoffs can
            // change the source even when its earlier revision matched.
            let Some((revision, copied_version)) = self.inputs.observe(
                runtime,
                self.span,
                Some((self.revision, self.copied_version)),
            )?
            else {
                return Ok(Reuse::Miss);
            };
            if let Some(rejection) = self.source_rejection(revision, copied_version) {
                return Ok(rejection);
            }
            timing.advance("mixed-owner-admission");
            // GPU complements keep ALL current ownership/source protections.
            // This receipt removes only queued copy planning and seed metadata;
            // it cannot replace a current writer or authorize a missing hole.
            executor.range_span(runtime, span)?;
        } else {
            // Unpublished image texels do not advance canonical input versions.
            executor.buffer_source_dependencies(runtime, span, false)?;
        }
        timing.advance("input-revision");
        let observed = match &self.inputs {
            inputs::Inputs::Cpu => sources
                .revision(runtime, self.span, &mut self.source)?
                .map(|revision| (revision, revision.2)),
            inputs::Inputs::Mixed(_) => self.inputs.observe(
                runtime,
                self.span,
                Some((self.revision, self.copied_version)),
            )?,
        };
        let Some((revision, copied_version)) = observed else {
            return Ok(Reuse::Miss);
        };
        if let Some(rejection) = self.source_rejection(revision, copied_version) {
            return Ok(rejection);
        }
        let across_body = !executor
            .gpu
            .recorded()
            .is_some_and(|r| r.same_body(self.recorded));
        timing.advance("copy-protection");
        let scope = executor
            .queued_input_scope
            .get_or_insert_with(Default::default);
        let original = (self.binding.1, self.binding.2, self.copy);
        let result = match &self.inputs {
            inputs::Inputs::Cpu => {
                shadow.reuse_input_copy(original, offset, size, across_body, scope)?
            }
            inputs::Inputs::Mixed(copies) => {
                shadow.reuse_input_copy_parts(original, offset, size, copies, across_body, scope)?
            }
        };
        match result {
            InputCopyReuse::Reused => {}
            InputCopyReuse::Changed => return Ok(Reuse::Miss),
            InputCopyReuse::MissingBaseline => return Ok(Reuse::MissingBaseline),
            InputCopyReuse::ReclaimedBaseline => return Ok(Reuse::ReclaimedBaseline),
            InputCopyReuse::MissingNativeCoverage => return Ok(Reuse::MissingNativeCoverage),
        }
        if !self.inputs.mixed() {
            timing.advance("residency");
            executor
                .gpu
                .ensure_buffer_resident(self.binding.0, offset, size)
                .map_err(Error::Renderer)?;
        }
        // The caller still declares physical uses, permissions, writes and a
        // fresh fault ticket. No admitted input is a completion receipt.
        Ok(Reuse::Ready(Reused {
            binding: (self.binding.0, offset, size),
            across_body,
            changed_layout: revision.3 != self.revision.3,
            mixed: self.inputs.mixed(),
            changed_complement: self.inputs.mixed() && revision.2 != self.revision.2,
        }))
    }

    fn source_rejection(&self, current: Revision, copied_version: u64) -> Option<Reuse> {
        if self.inputs.mixed() {
            // New/renewed captures could introduce CPU priority in a former
            // native hole. Keep their exact identity and append-only layout.
            if (self.revision.0, self.revision.1, self.revision.3)
                != (current.0, current.1, current.3)
            {
                return Some(Reuse::Miss);
            }
            // Every retained copied interval, including completed-GPU copies,
            // keeps its original invalidation maximum. Changes confined to the
            // native complement are admitted only by the fresh live gates and
            // complete current-scope coverage under the Shadow lock above.
            if copied_version != self.copied_version {
                return Some(Reuse::CopiedSourceChanged);
            }
        } else if !self.inputs.same_source(self.revision, current) {
            return Some(Reuse::Miss);
        }
        None
    }
}
