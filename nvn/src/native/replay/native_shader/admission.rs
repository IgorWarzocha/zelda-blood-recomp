//! One draw/dispatch attempt shares already-admitted immutable CPU inputs.
use super::*;
use crate::native::asynchronous::CapturedInputPart;
use std::collections::HashMap;
mod mapping;

type Revision = (u64, u64, u64, usize);

#[derive(Default)]
// Storage preparation only: each consumer still proves its own access and
// registers physical uses, writes and a fresh stage fault ticket.
pub(in crate::native::replay) struct Admission {
    ranges: HashMap<(u64, u64), Admitted>,
    pub(super) mappings: mapping::Mappings,
}

struct Admitted {
    binding: (u64, u64, u64),
    mapping: u64,
    revision: Revision,
    copy_version: u64,
    recorded: vk::Recorded,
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

impl Admitted {
    fn unchanged(&self, executor: &Executor, runtime: &Runtime) -> Result<bool, Error> {
        executor.pools.ensure_healthy(runtime)?;
        if self.mapping == runtime.pool_catalog()?.mapping_generation()
            && executor
                .gpu
                .recorded()
                .is_some_and(|r| r.same_body(self.recorded))
            && let Some(pool) = executor.pools.by_id(self.binding.0)
            && self.copy_version
                == pool
                    .shadow
                    .input_copy_version(self.binding.1, self.binding.2)?
            && Some(self.revision) == runtime.queued_input_revision()?
        {
            return Ok(true);
        }
        Ok(false)
    }
}

impl Admission {
    pub(in crate::native::replay) fn range(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
    ) -> Result<(u64, u64, u64), Error> {
        self.range_prepared(executor, runtime, range, transients, None)
    }

    pub(super) fn range_prepared(
        &mut self,
        executor: &mut Executor,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
        mapped: Option<(u64, crate::native::virtual_pool::Span)>,
    ) -> Result<(u64, u64, u64), Error> {
        if range.address == 0 || range.size == 0 || executor.command_cursor.is_none() {
            return executor.range_with_queued_inputs(runtime, range, transients);
        }
        let key = (range.address, range.size);
        if let Some(previous) = self.ranges.get(&key)
            && previous.unchanged(executor, runtime)?
        {
            return Ok(previous.binding);
        }
        self.ranges.remove(&key);
        // A completely seeded owner also admits its subwindows. Revalidate the
        // WHOLE original copy lineage: its version cannot be compared with a
        // projected subrange's version. Keep consumer uses and guards separate.
        for (&(address, size), previous) in &self.ranges {
            let Some(delta) = range.address.checked_sub(address) else {
                continue;
            };
            if delta <= size
                && range.size <= size - delta
                && previous.unchanged(executor, runtime)?
            {
                let offset = previous
                    .binding
                    .1
                    .checked_add(delta)
                    .ok_or(Error::Argument)?;
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("nvn: same-operation contained CPU-input admission reused; whole-owner mapping, queued revision and physical copy lineage validated; consumer access and fault guards retained"));
                return Ok((previous.binding.0, offset, range.size));
            }
        }
        let mapping = runtime.pool_catalog()?.mapping_generation();
        let binding = match mapped {
            Some((generation, span)) if generation == mapping => {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("nvn: coalesced mapping witness consumed directly by storage; live counter/image/alias/residency and queued input checks retained"));
                executor.range_span(runtime, span)?
            }
            _ => executor.range(runtime, range)?,
        };
        // Use the ACTUAL admitted plan once. Reconstructing raw packet parts
        // before/after this plan repeats its mapping, index and fragment walks.
        let revision = runtime.queued_input_revision()?;
        let queued = executor.queued_pool_inputs(runtime, range)?;
        let complete = complete_cpu(&queued, range.size);
        let binding = executor.seed_pool_inputs(runtime, binding, queued, transients)?;
        // GPU complements and retired payloads retain ordinary fresh admission.
        if !complete || mapping != runtime.pool_catalog()?.mapping_generation() {
            return Ok(binding);
        }
        let Some(revision) = revision else {
            return Ok(binding);
        };
        let Some(recorded) = executor.gpu.recorded() else {
            return Ok(binding);
        };
        let pool = executor
            .pools
            .by_id(binding.0)
            .ok_or(Error::Object(binding.0))?;
        let copy_version = pool.shadow.input_copy_version(binding.1, binding.2)?;
        if Some(revision) != runtime.queued_input_revision()? {
            return Ok(binding);
        }
        // Visibility revision covers packet invalidation and native writes.
        // Exact destination copy lineage covers body/prologue seeds, without
        // making a disjoint pool's input copy discard every earlier admission.
        self.ranges.insert(
            key,
            Admitted {
                binding,
                mapping,
                revision,
                copy_version,
                recorded,
            },
        );
        Ok(binding)
    }
}
