//! Close a neighbouring launch from the already materialized stage set.
use super::*;
use crate::native::provenance::Command;

impl Executor {
    pub(in crate::native::replay) fn draw_pair_stage_current(
        &mut self,
        runtime: &Runtime,
        readonly: &ReadOnlyInputs,
    ) -> bool {
        let Some(batch) = self.draw_bakes.ready.take() else {
            return false;
        };
        let current = (|| {
            if !batch.scope.current(runtime)?
                || (batch.body.is_some()
                    && !batch
                        .body
                        .zip(self.gpu.recorded())
                        .is_some_and(|(before, current)| before.same_body(current)))
            {
                return Ok::<_, Error>(false);
            }
            for source in batch.stages.iter().flat_map(|stage| &stage.sampled) {
                if !readonly.disjoint(source.span())
                    || !self.tape_sampled_current(runtime, source)?
                {
                    return Ok(false);
                }
            }
            batch.scope.current(runtime)
        })();
        self.draw_bakes.ready = Some(batch);
        current.unwrap_or(false)
    }

    pub(in crate::native::replay) fn prepare_draw_pair_stages(
        &mut self,
        runtime: &Runtime,
        next: Command,
        actual: &[Prepared],
        serials: impl Iterator<Item = u64>,
        transients: &mut Vec<u64>,
    ) -> Result<Option<Vec<Prepared>>, Error> {
        let Some(batch) = self.draw_bakes.ready.take() else {
            return Ok(None);
        };
        let prepared = (|| {
            if runtime.queued_draw_group(next.cursor)? != Some(batch.scope.identity.group)
                || batch.stages.len() != actual.len()
                || !batch.stages.iter().zip(actual).all(|(stage, actual)| {
                    Arc::ptr_eq(&stage.product, &actual.product)
                        && stage.images.len() == actual.images.len()
                        && stage.images.as_ptr() == actual.images.as_ptr()
                        && actual.written.is_empty()
                        && actual.image_writes.is_empty()
                })
            {
                return Ok(None);
            }
            let mut rows = Vec::with_capacity(actual.len());
            for ((stage, original), serial) in
                batch.stages.iter().zip(&batch.scope.globals).zip(serials)
            {
                let index = stage.product.artifact.stage.nvn_index();
                if let Some(original) = original {
                    let Some(next_roots) =
                        runtime.queued_native_root_snapshot(serial, index, Some(next.cursor))?
                    else {
                        return Ok(None);
                    };
                    if !original
                        .prepared_globals()
                        .zip(next_roots.roots.prepared_globals())
                        .is_some_and(|(original, next)| original.same_tape_plan(next))
                    {
                        return Ok(None);
                    }
                }
                rows.push((stage, serial));
            }
            if rows.len() != actual.len() {
                return Ok(None);
            }
            // Only private roots are created speculatively. Their own command
            // is reflected in the immutable fault context; no cursor retired.
            let previous = self.producer_command.replace(next);
            let result = rows
                .into_iter()
                .map(|(stage, serial)| {
                    self.instantiate_tape_stage(runtime, serial, stage, transients)
                })
                .collect::<Result<Vec<_>, _>>();
            self.producer_command = previous;
            result.map(Some)
        })();
        self.draw_bakes.ready = Some(batch);
        prepared
    }
}
