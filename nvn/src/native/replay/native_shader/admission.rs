//! One draw/dispatch attempt shares already-admitted immutable CPU inputs.
use super::*;
use crate::native::asynchronous::CapturedInputPart;
use std::collections::HashMap;

#[derive(Default)]
// Storage preparation only: each consumer still proves its own access and
// registers physical uses, writes and a fresh stage fault ticket.
pub(in crate::native::replay) struct Admission {
    ranges: HashMap<(u64, u64), Admitted>,
}

struct Admitted {
    binding: (u64, u64, u64),
    mapping: u64,
    source_revision: u64,
    native_version: u64,
    copy_version: u64,
    recorded: vk::Recorded,
    inputs: Vec<CapturedInputPart>,
}

fn same_inputs(a: &[CapturedInputPart], b: &[CapturedInputPart]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.output == b.output
                && Arc::ptr_eq(&a.bytes, &b.bytes)
                && a.offset == b.offset
                && a.cpu_changed == b.cpu_changed
                && a.completed_gpu == b.completed_gpu
        })
}

fn complete_cpu(inputs: &[CapturedInputPart], size: u64) -> bool {
    let mut end = 0;
    for part in inputs {
        if part.completed_gpu || part.output.start != end || part.output.end <= end {
            return false;
        }
        end = part.output.end;
    }
    size != 0 && end == size
}

impl Admission {
    pub(in crate::native::replay) fn range(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        if range.address == 0 || range.size == 0 || executor.command_cursor.is_none() {
            return executor.range_with_queued_inputs(runtime, range, transients);
        }
        executor.pools.ensure_healthy(runtime)?;
        let key = (range.address, range.size);
        if let Some(previous) = self.ranges.get(&key) {
            let mapping = runtime.pool_catalog()?.mapping_generation();
            if previous.mapping == mapping
                && previous.source_revision == executor.pools.source_revision()
                && executor
                    .gpu
                    .recorded()
                    .is_some_and(|r| r.same_body(previous.recorded))
                && let Some(pool) = executor.pools.by_id(previous.binding.0)
                && previous.native_version
                    == runtime.native_content_version(
                        pool.shadow.span.serial,
                        previous.binding.1,
                        previous.binding.2,
                    )?
                && previous.copy_version
                    == pool
                        .shadow
                        .input_copy_version(previous.binding.1, previous.binding.2)?
                && same_inputs(
                    &previous.inputs,
                    &runtime.captured_input_parts(range.address, range.size)?,
                )
                && previous.source_revision == executor.pools.source_revision()
            {
                return Ok(previous.binding);
            }
        }
        self.ranges.remove(&key);
        // Observe before AND after admission: a bridge/copy can invalidate the
        // packet while preparing this very range. Never stamp that old verdict
        // with the post-copy generation.
        let mapping = runtime.pool_catalog()?.mapping_generation();
        let inputs = runtime.captured_input_parts(range.address, range.size)?;
        let binding = executor.range(runtime, range)?;
        let serial = executor
            .pools
            .by_id(binding.0)
            .ok_or(Error::Object(binding.0))?
            .shadow
            .span
            .serial;
        let native_version = runtime.native_content_version(serial, binding.1, binding.2)?;
        let queued = executor.queued_pool_inputs(runtime, range)?;
        let complete = complete_cpu(&inputs, range.size) && same_inputs(&inputs, &queued);
        let binding = executor.seed_pool_inputs(runtime, binding, queued, transients)?;
        let source_revision = executor.pools.source_revision();
        // GPU complements and retired payloads retain ordinary fresh admission.
        // Only a complete original CPU generation has an immutable value owner
        // independent of writer retirement and current native CPU stores.
        if !complete
            || mapping != runtime.pool_catalog()?.mapping_generation()
            || !same_inputs(
                &inputs,
                &runtime.captured_input_parts(range.address, range.size)?,
            )
            || native_version != runtime.native_content_version(serial, binding.1, binding.2)?
        {
            return Ok(binding);
        }
        let pool = executor
            .pools
            .by_id(binding.0)
            .ok_or(Error::Object(binding.0))?;
        let Some(recorded) = executor.gpu.recorded() else {
            return Ok(binding);
        };
        let copy_version = pool.shadow.input_copy_version(binding.1, binding.2)?;
        if source_revision != executor.pools.source_revision() {
            return Ok(binding);
        }
        self.ranges.insert(
            key,
            Admitted {
                binding,
                mapping,
                source_revision,
                native_version,
                copy_version,
                recorded,
                inputs,
            },
        );
        Ok(binding)
    }
}
