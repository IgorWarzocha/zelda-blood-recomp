//! Retain complete CPU-input admission through unchanged recording-body draws.
use super::*;
use crate::native::asynchronous::{CapturedInputPart, NativeInputCut};
use crate::native::fast_map::FastMap;
use crate::native::virtual_pool::Span;

type Revision = (u64, u64, u64, usize);
type Command = (u64, u64, usize);
const LIMIT: usize = 4096;

#[derive(Default)]
// Storage preparation only: each consumer still proves its own access and
// registers physical uses, writes and a fresh stage fault ticket.
pub(in crate::native::replay) struct Admission {
    ranges: FastMap<(u64, u64), Admitted>,
    cut: Option<NativeInputCut>,
    body: Option<vk::Recorded>,
    command: Option<Command>,
    operation_ranges: Vec<(u64, u64)>,
    reused: u64,
    reused_commands: u64,
}

struct Admitted {
    binding: (u64, u64, u64),
    span: Span,
    mapping: u64,
    revision: Revision,
    copy_version: u64,
    recorded: vk::Recorded,
    command: Command,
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
    fn reuse(
        &self,
        executor: &mut Executor,
        runtime: &Runtime,
        delta: u64,
        size: u64,
    ) -> Result<Option<(u64, u64, u64)>, Error> {
        executor.pools.ensure_healthy(runtime)?;
        if self.mapping != runtime.pool_catalog()?.mapping_generation()
            || !executor
                .gpu
                .recorded()
                .is_some_and(|r| r.same_body(self.recorded))
        {
            return Ok(None);
        }
        let Some(pool) = executor.pools.by_id(self.binding.0) else {
            return Ok(None);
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
        // Reservations can appear independently of content changes. Their
        // ordinary dependency gates remain live on every new consumer.
        runtime.counter_span_dependency(&[span])?;
        runtime.canonical_image_consumer_boundary(&[span], runtime.replay_recording)?;
        // A resident image owns unpublished texels without changing canonical
        // source versions. Its bridge must run before trusting a pool receipt.
        executor.admit_texture_buffer_consumer(runtime, span)?;
        executor.buffer_alias_dependency(runtime, &[span], Some(span.serial))?;
        if !executor
            .gpu
            .recorded()
            .is_some_and(|recorded| recorded.same_body(self.recorded))
            || Some(self.revision) != runtime.queued_input_range_revision(self.span)?
        {
            return Ok(None);
        }
        let scope = executor
            .queued_input_scope
            .get_or_insert_with(Default::default);
        if !shadow.reuse_input_copy(
            (self.binding.1, self.binding.2, self.copy_version),
            offset,
            size,
            scope,
        )? {
            return Ok(None);
        }
        executor
            .gpu
            .ensure_buffer_resident(self.binding.0, offset, size)
            .map_err(Error::Renderer)?;
        // NativeBufferUse still declares this consumer's physical touch,
        // permissions and stage. No prior root or fault verdict is reused.
        Ok(Some((self.binding.0, offset, size)))
    }
}

impl Admission {
    fn begin(&mut self, executor: &Executor, runtime: &Runtime) -> Result<(), Error> {
        let body = executor.gpu.recorded();
        if self.command != executor.command_cursor
            || !body.zip(self.body).is_some_and(|(a, b)| a.same_body(b))
        {
            let cut = runtime.queued_native_input_cut()?;
            let same_cut = cut
                .as_ref()
                .zip(self.cut.as_ref())
                .is_some_and(|(a, b)| a.same(b));
            if !same_cut || !body.zip(self.body).is_some_and(|(a, b)| a.same_body(b)) {
                self.ranges.clear();
            }
            self.cut = cut;
            self.body = body;
            self.command = executor.command_cursor;
            self.operation_ranges.clear();
        }
        Ok(())
    }

    fn reused(&mut self, key: (u64, u64), across_commands: bool) {
        if !self.operation_ranges.contains(&key) {
            self.operation_ranges.push(key);
        }
        self.reused += 1;
        self.reused_commands += u64::from(across_commands);
        if self.reused.is_power_of_two() {
            eprintln!(
                "nvn: complete queued input admission reused={} across_commands={} retained={}; exact queued source and copy lineage, current consumer protection, dependencies and fault guards retained",
                self.reused,
                self.reused_commands,
                self.ranges.len(),
            );
        }
    }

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
        self.begin(executor, runtime)?;
        let key = (range.address, range.size);
        if let Some(previous) = self.ranges.get(&key)
            && let Some(binding) = previous.reuse(executor, runtime, 0, range.size)?
        {
            let across_commands = Some(previous.command) != executor.command_cursor;
            self.reused(key, across_commands);
            return Ok(binding);
        }
        self.ranges.remove(&key);
        // A completely seeded owner also admits its subwindows. Revalidate the
        // WHOLE original copy lineage: its version cannot be compared with a
        // projected subrange's version. Keep consumer uses and guards separate.
        // Containment scans only this operation's small set, never every
        // distinct uniform window accumulated across a long command buffer.
        for index in 0..self.operation_ranges.len() {
            let (address, size) = self.operation_ranges[index];
            let Some(previous) = self.ranges.get(&(address, size)) else {
                continue;
            };
            let Some(delta) = range.address.checked_sub(address) else {
                continue;
            };
            if delta <= size
                && range.size <= size - delta
                && let Some(binding) = previous.reuse(executor, runtime, delta, range.size)?
            {
                let across_commands = Some(previous.command) != executor.command_cursor;
                self.reused((address, size), across_commands);
                return Ok(binding);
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
        let pool = executor
            .pools
            .by_id(binding.0)
            .ok_or(Error::Object(binding.0))?;
        let span = Span {
            offset: binding.1,
            size: binding.2,
            cpu_address: pool
                .shadow
                .span
                .cpu_address
                .map(|base| base.checked_add(binding.1).ok_or(Error::Argument))
                .transpose()?,
            ..pool.shadow.span
        };
        let revision = runtime.queued_input_range_revision(span)?;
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
        if Some(revision) != runtime.queued_input_range_revision(span)? {
            return Ok(binding);
        }
        // Keep only bounded metadata, never capture payloads. Recording-body
        // and CPU-acquire cuts retire the complete set; exact range versions
        // preserve unrelated entries through disjoint native/canonical writes.
        if self.ranges.len() >= LIMIT {
            self.ranges.clear();
            self.operation_ranges.clear();
        }
        self.ranges.insert(
            key,
            Admitted {
                binding,
                span,
                mapping,
                revision,
                copy_version,
                recorded,
                command: executor.command_cursor.ok_or(Error::Argument)?,
            },
        );
        self.body = Some(recorded);
        if !self.operation_ranges.contains(&key) {
            self.operation_ranges.push(key);
        }
        Ok(binding)
    }
}
