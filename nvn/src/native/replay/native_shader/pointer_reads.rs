//! Ordered scalar discovery parks the consumer before its guest GPU operation.
use super::*;
use crate::native::{ReplayEpoch, virtual_pool::Span};
use std::collections::HashMap;

type Command = (u64, u64, usize);

struct Read {
    span: Span,
    pool_serial: u64,
    generation: u64,
    version: u64,
    epoch: ReplayEpoch,
    recorded: Option<vk::RecordedBufferReadback>,
    submitted: Option<vk::BufferReadbackTicket>,
    bytes: Option<Vec<u8>>,
}

#[derive(Default)]
pub(in crate::native::replay) struct Reads {
    commands: HashMap<Command, HashMap<(u64, u64), Read>>,
    requested: u64,
    resolved: u64,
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

    pub(in crate::native::replay) fn finish(&mut self, command: Command) {
        self.commands.remove(&command);
    }

    pub(in crate::native::replay) fn invalidate_inputs(&mut self, span: Span) {
        // Queued CPU body copies are not guest GPU stores, but they can change
        // a scalar already observed by another suspended queue's consumer.
        for reads in self.commands.values_mut() {
            reads.retain(|_, read| {
                let same = read.span.serial == span.serial
                    && read.span.offset < span.offset.saturating_add(span.size)
                    && span.offset < read.span.offset.saturating_add(read.span.size);
                let alias = read
                    .span
                    .cpu_address
                    .zip(span.cpu_address)
                    .is_some_and(|(a, b)| {
                        a < b.saturating_add(span.size) && b < a.saturating_add(read.span.size)
                    });
                !same && !alias
            });
        }
    }
}

impl Executor {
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
        if !runtime
            .gpu_pool(range.address)
            .is_ok_and(|pool| pool.serial == read.pool_serial && pool.generation == read.generation)
            || runtime.texture_source_version(read.span.serial, read.span.offset, read.span.size)?
                != read.version
        {
            return Ok(None);
        }
        Ok(read
            .bytes
            .as_deref()
            .and_then(|bytes| bytes.try_into().ok()))
    }

    pub(super) fn poll_native_pointer_reads(&mut self, runtime: &Runtime) -> Result<(), Error> {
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
            read.bytes = Some(
                ticket
                    .with_ranges(&completed, |ranges| ranges[0].to_vec())
                    .map_err(Error::Renderer)?,
            );
            read.submitted = None;
            self.native_pointer_reads.resolved += 1;
        }
        Ok(())
    }

    pub(super) fn request_native_pointer_reads(
        &mut self,
        runtime: &Runtime,
        mut ranges: Vec<Range>,
        transients: &mut Vec<u64>,
    ) -> Result<(), Error> {
        let Some(command) = self.command_cursor else {
            return Ok(());
        };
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
                continue;
            };
            let [span] = spans.as_slice() else { continue };
            // Actual image/alias producers transfer their source into this
            // pool at admission. Its pre-transfer Shadow is not their coverage.
            let binding = self.range(runtime, range)?;
            // Never replace missing queued bytes with a later CPU arena.
            if !self.queued_candidate_available(runtime, range)? {
                continue;
            }
            let pool = runtime.gpu_pool(range.address)?;
            let binding = self.seed_queued_pool_inputs(runtime, range, binding, transients)?;
            let version = runtime.texture_source_version(span.serial, span.offset, span.size)?;
            let recorded = self
                .gpu
                .record_buffer_readbacks(&[vk::BufferReadback {
                    buffer: binding.0,
                    offset: binding.1,
                    size: range.size,
                }])
                .map_err(Error::Renderer)?;
            let epoch = runtime.active_replay_epoch()?;
            self.native_pointer_reads
                .commands
                .entry(command)
                .or_default()
                .insert(
                    (range.address, range.size),
                    Read {
                        span: *span,
                        pool_serial: pool.serial,
                        generation: pool.generation,
                        version,
                        epoch,
                        recorded: Some(recorded),
                        submitted: None,
                        bytes: None,
                    },
                );
            self.native_pointer_reads.requested += 1;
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
