//! Ordered scalar discovery parks the consumer before its guest GPU operation.
use super::*;
use crate::native::DeviceSession;
use crate::native::{ReplayEpoch, virtual_pool::Span};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
mod batch;
mod diagnostics;
mod request;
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
    pending: Option<vk::Recorded>,
    bytes: Option<[u8; 8]>,
    issued: Cell<Option<trace::Issued>>,
}

impl Read {
    fn payload(&self) -> Option<&[u8]> {
        self.bytes.as_ref()?.get(..self.span.size as usize)
    }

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
        let Some(observed) = self.payload() else {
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
    batches: Vec<batch::Batch>,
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
            batches: Vec::new(),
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
        if let Some(batch) = batch {
            for pending in &mut self.batches {
                pending.bind(batch)?;
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn finish(&mut self, command: Command) {
        self.batches.retain(|batch| batch.command != command);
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
            if read.pending.is_some_and(|r| last.same_body(r)) {
                let pool = self
                    .memory
                    .pools
                    .get(&read.span.serial)
                    .ok_or(Error::Argument)?;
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
        runtime: &DeviceSession,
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
        let Some(pool) = self.memory.pools.get(&read.span.serial) else {
            return Ok(false);
        };
        Ok(Some(
            pool.shadow
                .input_copy_version(read.span.offset, read.span.size)?,
        ) == read.copies)
    }

    pub(in crate::native::replay) fn native_pointer_bytes<const N: usize>(
        &self,
        runtime: &DeviceSession,
        range: Range,
        caller: Caller,
    ) -> Result<Option<[u8; N]>, Error> {
        self.native_pointer_reads
            .bytes(self, runtime, range, caller)
    }
}
