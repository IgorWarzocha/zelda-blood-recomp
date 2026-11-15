//! Ordered scalar discovery parks the consumer before its guest GPU operation.
use super::*;
use crate::native::asynchronous::CapturedInputPart;
use crate::native::{ReplayEpoch, virtual_pool::Span};
use std::collections::HashMap;
use std::sync::Arc;
mod retained;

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
    bytes: Option<Arc<Vec<u8>>>,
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

#[derive(Default)]
pub(in crate::native::replay) struct Reads {
    commands: HashMap<Command, HashMap<(u64, u64), Read>>,
    retained: retained::Sources,
    requested: u64,
    resolved: u64,
    unavailable: u64,
}

impl Reads {
    pub(in crate::native::replay) fn bind(
        &mut self,
        batch: Option<vk::SubmittedBatch>,
    ) -> Result<(), Error> {
        for read in self
            .commands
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

    pub(in crate::native::replay) fn finish(&mut self, command: Command) -> Result<(), Error> {
        if let Some(reads) = self.commands.remove(&command) {
            for read in reads.into_values() {
                self.retained.insert(read)?;
            }
        }
        Ok(())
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
        for (owner, reads) in &mut self.commands {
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
        self.retained.invalidate_inputs(copies, before, after)?;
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
            .values_mut()
            .flat_map(|r| r.values_mut())
        {
            if read
                .recorded
                .as_ref()
                .is_some_and(|r| last.same_body(r.recorded()))
            {
                let pool = self.pools.get(&read.span.serial).ok_or(Error::Argument)?;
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

    pub(in crate::native::replay) fn native_pointer_inputs(
        &self,
        runtime: &Runtime,
        range: Range,
        spans: &[Span],
    ) -> Result<Vec<CapturedInputPart>, Error> {
        let Some(cut) = runtime
            .queued_input_revision()?
            .map(|(ticket, cpu, _, _)| (ticket, cpu))
        else {
            return Ok(Vec::new());
        };
        let reads = self
            .command_cursor
            .and_then(|command| self.native_pointer_reads.commands.get(&command));
        let mut parts = Vec::new();
        for read in reads
            .into_iter()
            .flat_map(|reads| reads.values())
            .chain(self.native_pointer_reads.retained.at(cut, spans))
        {
            let (address, size) = (read.address, read.span.size);
            let lo = address.max(range.address);
            let hi = address
                .saturating_add(size)
                .min(range.address.saturating_add(range.size));
            if lo >= hi || !self.native_pointer_read_current(runtime, read, Some(cut))? {
                continue;
            }
            if let Some(bytes) = &read.bytes {
                parts.push(CapturedInputPart {
                    output: lo - range.address..hi - range.address,
                    bytes: bytes.clone(),
                    offset: (lo - address) as usize,
                    cpu_changed: false,
                    completed_gpu: true,
                });
            }
        }
        parts.sort_unstable_by_key(|part| part.output.start);
        if !parts.is_empty() {
            use std::sync::atomic::{AtomicU64, Ordering};
            static USED: AtomicU64 = AtomicU64::new(0);
            let count = USED.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: packet-cut ordered scalar GPU sources={count} command={:?} address={:#x} bytes={} fragments={}; fault-checked immutable output, exact CPU-acquire/mapping/native/copy lineage, no CPU authority",
                    self.command_cursor,
                    range.address,
                    range.size,
                    parts.len()
                );
            }
        }
        Ok(parts)
    }

    pub(in crate::native::replay) fn native_pointer_bytes<const N: usize>(
        &self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<Option<[u8; N]>, Error> {
        let Some(command) = self.command_cursor else {
            return Ok(None);
        };
        let Some(read) = self
            .native_pointer_reads
            .commands
            .get(&command)
            .and_then(|reads| reads.get(&(range.address, range.size)))
        else {
            return Ok(None);
        };
        let cut = runtime
            .queued_input_revision()?
            .map(|(ticket, cpu, _, _)| (ticket, cpu));
        if !self.native_pointer_read_current(runtime, read, cut)? {
            return Ok(None);
        }
        Ok(read
            .bytes
            .as_deref()
            .and_then(|bytes| bytes.as_slice().try_into().ok()))
    }

    pub(in crate::native::replay) fn poll_native_pointer_reads(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor else {
            return Ok(());
        };
        let Some(reads) = self.native_pointer_reads.commands.get_mut(&command) else {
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
            read.bytes = Some(Arc::new(
                ticket
                    .with_ranges(&completed, |ranges| ranges[0].to_vec())
                    .map_err(Error::Renderer)?,
            ));
            read.submitted = None;
            self.native_pointer_reads.resolved += 1;
        }
        Ok(())
    }

    pub(super) fn request_native_pointer_reads(
        &mut self,
        runtime: &Runtime,
        source: [u8; 32],
        mut ranges: Vec<Range>,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor else {
            return Ok(());
        };
        let selected = crate::native::asynchronous::root_receipt::selected(source);
        ranges.sort_unstable_by_key(|range| (range.address, range.size));
        ranges.dedup_by_key(|range| (range.address, range.size));
        let mut pending = None;
        for range in ranges {
            if self
                .native_pointer_reads
                .commands
                .get(&command)
                .and_then(|reads| reads.get(&(range.address, range.size)))
                .is_some_and(|read| read.bytes.is_none())
            {
                pending = self.native_pointer_reads.commands[&command]
                    .get(&(range.address, range.size))
                    .map(|read| read.epoch);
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
                if selected || count.is_power_of_two() {
                    eprintln!(
                        "nvn: ordered native pointer source unavailable count={count} command={command:?} address={:#x} bytes={} backing={} offset={:#x} native_binding={binding:?} queued_cpu_retired_copy_gpu_hole_bytes={coverage:?}; no complete exact queued CPU/live GPU/checked retired-output coverage, read not issued",
                        range.address, range.size, span.serial, span.offset,
                    );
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
            self.native_pointer_reads
                .commands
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
            return Err(Error::ReplayDependency(epoch));
        }
        Ok(())
    }
}
