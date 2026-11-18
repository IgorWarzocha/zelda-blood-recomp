//! Ordered scalar discovery parks the consumer before its guest GPU operation.
use super::*;
use crate::native::{ReplayEpoch, virtual_pool::Span};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;
mod diagnostics;
mod retained;
mod trace;
pub(in crate::native::replay) use trace::Caller;

type Command = (u64, u64, usize);
type Cut = (u64, u64);

struct Read {
    cut: Cut,
    address: u64,
    span: Span,
    pool_serial: u64,
    generation: u64,
    version: u64,
    copies: Option<u64>,
    epoch: ReplayEpoch,
    recorded: Option<vk::RecordedBufferReadback>,
    submitted: Option<vk::BufferReadbackTicket>,
    bytes: Option<Arc<[u8]>>,
    issued: Cell<Option<trace::Issued>>,
}

impl Read {
    fn copied(
        &mut self,
        copies: &[(Span, &[u8])],
        before: &crate::native::range_versions::Versions,
        after: &crate::native::range_versions::Versions,
    ) -> Result<bool, Error> {
        if !copies
            .iter()
            .all(|&(span, bytes)| self.unchanged_by_copy(span, bytes))
        {
            return Ok(false);
        }
        if self.copies.is_some()
            && copies
                .iter()
                .any(|(span, _)| self.span.serial == span.serial)
        {
            if self.copies != Some(before.version(self.span.offset, self.span.size)?) {
                return Ok(false);
            }
            self.copies = Some(after.version(self.span.offset, self.span.size)?);
        }
        Ok(true)
    }

    fn unchanged_by_copy(&self, span: Span, bytes: &[u8]) -> bool {
        let coordinates = if self.span.serial == span.serial {
            Some((self.span.offset, span.offset))
        } else {
            self.span.cpu_address.zip(span.cpu_address)
        };
        let Some((read, copy)) = coordinates else {
            return true;
        };
        let lo = read.max(copy);
        let hi = (read.saturating_add(self.span.size)).min(copy.saturating_add(span.size));
        if lo >= hi {
            return true;
        }
        // The copy is already recorded. Preserve an observed scalar only when
        // its EXACT overlapping bytes stay identical. Pending/unvalidated
        // readbacks cannot prove that and must still be invalidated.
        let Some(observed) = self.bytes.as_ref() else {
            return false;
        };
        let (Ok(read_at), Ok(copy_at), Ok(size)) = (
            usize::try_from(lo - read),
            usize::try_from(lo - copy),
            usize::try_from(hi - lo),
        ) else {
            return false;
        };
        match (
            observed.get(read_at..read_at + size),
            bytes.get(copy_at..copy_at + size),
        ) {
            (Some(old), Some(new)) => old == new,
            _ => false,
        }
    }
}

pub(in crate::native::replay) struct Reads {
    commands: RefCell<HashMap<Command, HashMap<(u64, u64), Read>>>,
    retained: RefCell<retained::Cache>,
    trace: Option<Box<RefCell<trace::Trace>>>,
    requested: u64,
    resolved: u64,
    unavailable: u64,
}

impl Default for Reads {
    fn default() -> Self {
        Self {
            commands: Default::default(),
            retained: Default::default(),
            trace: trace::Trace::from_env(),
            requested: 0,
            resolved: 0,
            unavailable: 0,
        }
    }
}

impl Reads {
    pub(in crate::native::replay) fn contains_command(&self, command: Command) -> bool {
        self.commands
            .borrow()
            .get(&command)
            .is_some_and(|reads| !reads.is_empty())
    }

    pub(in crate::native::replay) fn bind(
        &mut self,
        batch: Option<vk::SubmittedBatch>,
    ) -> Result<(), Error> {
        for read in self
            .commands
            .get_mut()
            .values_mut()
            .flat_map(|reads| reads.values_mut())
        {
            if read.recorded.as_ref().is_some_and(|recorded| {
                batch.is_some_and(|batch| {
                    batch.command_buffers().0 == recorded.recorded().command_buffer()
                })
            }) {
                let recorded = read.recorded.take().ok_or(Error::Argument)?;
                read.submitted = Some(
                    batch
                        .ok_or(Error::Argument)?
                        .bind_buffer_readback(recorded)
                        .map_err(Error::Renderer)?,
                );
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn finish(&mut self, command: Command) {
        if let Some(reads) = self.commands.get_mut().remove(&command) {
            for read in reads.into_values() {
                self.retained.get_mut().insert(read);
            }
        }
    }

    pub(in crate::native::replay) fn invalidate_inputs(
        &mut self,
        command: Option<Command>,
        copies: &[(Span, &[u8])],
        before: &crate::native::range_versions::Versions,
        after: &crate::native::range_versions::Versions,
    ) -> Result<bool, Error> {
        // Queued CPU body copies are not guest GPU stores, but they can change
        // a scalar already observed by another suspended queue's consumer.
        let mut restart = false;
        for (owner, reads) in self.commands.get_mut() {
            let mut removed = Vec::new();
            for (key, read) in reads.iter_mut() {
                let keep = read.copied(copies, before, after)?;
                restart |= !keep && command == Some(*owner);
                if !keep {
                    removed.push(*key);
                }
            }
            for key in removed {
                reads.remove(&key);
            }
        }
        self.retained.get_mut().copied(copies, before, after)?;
        Ok(restart)
    }
}

impl Executor {
    pub(in crate::native::replay) fn freeze_native_pointer_reads(
        &mut self,
        last: vk::Recorded,
    ) -> Result<(), Error> {
        for read in self
            .native_pointer_reads
            .commands
            .get_mut()
            .values_mut()
            .flat_map(|r| r.values_mut())
        {
            if read
                .recorded
                .as_ref()
                .is_some_and(|r| last.same_body(r.recorded()))
            {
                let pool = self.pools.get(&read.span.serial).ok_or(Error::Argument)?;
                if let Some(issued) = read.issued.get_mut()
                    && issued.gpu_only_buffer != Some(pool.id)
                {
                    issued.gpu_only_buffer = None;
                }
                read.copies = Some(
                    pool.shadow
                        .input_copy_version(read.span.offset, read.span.size)?,
                );
            }
        }
        Ok(())
    }

    fn native_pointer_read_current(
        &self,
        runtime: &Runtime,
        read: &Read,
        cut: Option<Cut>,
    ) -> Result<bool, Error> {
        if Some(read.cut) != cut
            || !runtime.gpu_pool(read.address).is_ok_and(|pool| {
                pool.serial == read.pool_serial && pool.generation == read.generation
            })
            || runtime.native_content_version(read.span.serial, read.span.offset, read.span.size)?
                != read.version
        {
            return Ok(false);
        }
        let Some(pool) = self.pools.get(&read.span.serial) else {
            return Ok(false);
        };
        Ok(Some(
            pool.shadow
                .input_copy_version(read.span.offset, read.span.size)?,
        ) == read.copies)
    }

    pub(in crate::native::replay) fn native_pointer_bytes<const N: usize>(
        &self,
        runtime: &Runtime,
        range: Range,
        caller: Caller,
    ) -> Result<Option<[u8; N]>, Error> {
        self.native_pointer_reads
            .bytes(self, runtime, range, caller)
    }

    pub(in crate::native::replay) fn poll_native_pointer_reads(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor else {
            return Ok(());
        };
        let Some(reads) = self
            .native_pointer_reads
            .commands
            .get_mut()
            .get_mut(&command)
        else {
            return Ok(());
        };
        for read in reads.values_mut().filter(|read| read.bytes.is_none()) {
            // Canonical completion also includes the real prefix's guest
            // shader fault verdicts. A timeline signal alone is insufficient.
            if !runtime.canonical_epoch_done(read.epoch)? {
                continue;
            }
            let ticket = read.submitted.as_ref().ok_or(Error::Argument)?;
            let completed = self
                .gpu
                .completion_waiter()
                .poll()
                .map_err(Error::Renderer)?
                .ok_or(Error::Argument)?;
            read.bytes = Some(
                ticket
                    .with_ranges(&completed, |ranges| Arc::from(ranges[0]))
                    .map_err(Error::Renderer)?,
            );
            read.submitted = None;
            self.native_pointer_reads.resolved += 1;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn request_native_pointer_reads(
        &mut self,
        runtime: &Runtime,
        caller: Caller,
        source: [u8; 32],
        mut ranges: Vec<Range>,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor else {
            return Ok(());
        };
        let selected = crate::native::asynchronous::root_receipt::selected(source);
        let traced = self
            .native_pointer_reads
            .trace
            .as_mut()
            .is_some_and(|trace| trace.get_mut().selected(command));
        ranges.sort_unstable_by_key(|range| (range.address, range.size));
        ranges.dedup_by_key(|range| (range.address, range.size));
        let mut pending = None;
        for range in ranges {
            if let Some(read) = self
                .native_pointer_reads
                .commands
                .get_mut()
                .get(&command)
                .and_then(|reads| reads.get(&(range.address, range.size)))
                .filter(|read| read.bytes.is_none())
            {
                pending = Some(read.epoch);
                continue;
            }
            let Ok(spans) = runtime.gpu_spans(range.address, range.size) else {
                if selected {
                    eprintln!(
                        "nvn: selected ordered scalar source command={command:?} address={:#x} bytes={} outcome=unmapped-queued-source",
                        range.address, range.size
                    );
                }
                continue;
            };
            let [span] = spans.as_slice() else {
                if selected {
                    eprintln!(
                        "nvn: selected ordered scalar source command={command:?} address={:#x} bytes={} outcome=multiple-backing-spans count={}",
                        range.address,
                        range.size,
                        spans.len()
                    );
                }
                continue;
            };
            // Actual image/alias producers transfer their source into this
            // pool at admission. Its pre-transfer Shadow is not their coverage.
            let binding = self.range(runtime, range)?;
            // Never replace missing queued bytes with a later CPU arena.
            let (available, coverage, inputs) = self.queued_candidate_coverage(runtime, range)?;
            if !available {
                self.native_pointer_reads.unavailable += 1;
                let count = self.native_pointer_reads.unavailable;
                if selected || count <= 8 || count.is_power_of_two() {
                    let native_sources = self
                        .pools
                        .by_id(binding.0)
                        .ok_or(Error::Object(binding.0))?
                        .shadow
                        .packet_source_facts(runtime, binding.1, binding.2)?;
                    let cut = runtime
                        .queued_input_revision()?
                        .map(|(ticket, cpu, _, _)| (ticket, cpu));
                    eprintln!(
                        "nvn: ordered native pointer source unavailable count={count} command={command:?} address={:#x} bytes={} backing={} offset={:#x} native_binding={binding:?} queued_cpu_retired_copy_gpu_hole_bytes={coverage:?} cut={cut:?} packet_native_sources={native_sources:?}; no complete exact queued CPU/live GPU/checked retired-output coverage, read not issued",
                        range.address, range.size, span.serial, span.offset,
                    );
                    diagnostics::unavailable(self, runtime, command, range, *span, binding);
                }
                continue;
            }
            let pool = runtime.gpu_pool(range.address)?;
            // Keep the exact admitted immutable sources through their real
            // copies; another completion must not replace the coverage plan.
            let binding = self.seed_pool_inputs(runtime, binding, inputs, transients)?;
            let version = runtime.native_content_version(span.serial, span.offset, span.size)?;
            let recorded = self
                .gpu
                .record_buffer_readbacks(&[vk::BufferReadback {
                    buffer: binding.0,
                    offset: binding.1,
                    size: range.size,
                }])
                .map_err(Error::Renderer)?;
            let epoch = runtime.active_replay_epoch()?;
            let cut = runtime
                .queued_input_revision()?
                .map(|(ticket, cpu, _, _)| (ticket, cpu))
                .ok_or(Error::Argument)?;
            if platform::frame_trace::event_enabled("ordered_scalar_readback") {
                let (queue, submission, cursor) = command;
                platform::frame_trace::event(
                    "ordered_scalar_readback",
                    format_args!(
                        "queue={queue} submission={submission} cursor={cursor} caller={caller:?} epoch={} size={} backing={} offset={} version={version} binding={binding:?} coverage={coverage:?} recorded={:?}",
                        epoch.0,
                        range.size,
                        span.serial,
                        span.offset,
                        self.gpu.recorded()
                    ),
                );
            }
            self.native_pointer_reads
                .commands
                .get_mut()
                .entry(command)
                .or_default()
                .insert(
                    (range.address, range.size),
                    Read {
                        cut,
                        address: range.address,
                        span: *span,
                        pool_serial: pool.serial,
                        generation: pool.generation,
                        version,
                        copies: None,
                        epoch,
                        recorded: Some(recorded),
                        submitted: None,
                        bytes: None,
                        issued: Cell::new(
                            (traced && matches!(range.size, 4 | 8)).then_some(trace::Issued {
                                caller,
                                gpu_only_buffer: (coverage == [0, 0, range.size]
                                    && binding.1 == span.offset
                                    && binding.2 == span.size)
                                    .then_some(binding.0),
                            }),
                        ),
                    },
                );
            self.native_pointer_reads.requested += 1;
            if selected || self.native_pointer_reads.requested.is_power_of_two() {
                eprintln!(
                    "nvn: ordered native pointer source admitted command={command:?} address={:#x} bytes={} backing={} offset={:#x} version={version} native_binding={binding:?} queued_cpu_retired_copy_gpu_hole_bytes={coverage:?}; exact queued copy/producer coverage, immutable readback recorded before consumer",
                    range.address, range.size, span.serial, span.offset,
                );
            }
            pending = Some(epoch);
        }
        if let Some(epoch) = pending {
            let count = self.native_pointer_reads.requested;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: ordered native pointer readbacks requested={count} resolved={} command={command:?} epoch={}; exact queued/GPU scalar bytes, consumer not issued",
                    self.native_pointer_reads.resolved, epoch.0
                );
            }
            return Err(Error::blocked_on_replay(epoch));
        }
        Ok(())
    }
}
