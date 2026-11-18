//! Completed scalar receipts can outlive a command, never their original cut.
use super::*;
use crate::native::range_versions::Versions;
use std::collections::{BTreeMap, VecDeque};
use trace::Event;

type Key = (Cut, u64, u64);
const LIMIT: usize = 1024;
const MAX_BYTES: u64 = 8;

fn queued_cut(runtime: &Runtime) -> Result<Option<Cut>, Error> {
    Ok(runtime
        .queued_input_revision()?
        .map(|(ticket, cpu, _, _)| (ticket, cpu)))
}

struct Entry {
    read: Read,
    order: u64,
}

impl Entry {
    fn promote(&self) -> Read {
        let read = &self.read;
        Read {
            cut: read.cut,
            address: read.address,
            span: read.span,
            pool_serial: read.pool_serial,
            generation: read.generation,
            version: read.version,
            copies: read.copies,
            epoch: read.epoch,
            pending: None,
            bytes: read.bytes,
            relocated: false,
            issued: Cell::new(None),
        }
    }
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<Key, Entry>,
    physical: BTreeMap<(u64, u64), Vec<Key>>,
    cpu: BTreeMap<u64, Vec<Key>>,
    order: VecDeque<(Key, u64)>,
    next: u64,
    bytes: usize,
    promotions: u64,
    rejected: u64,
    invalidated: u64,
    evicted: u64,
}

fn unindex<K: Ord>(index: &mut BTreeMap<K, Vec<Key>>, at: &K, key: Key) {
    if let Some(keys) = index.get_mut(at) {
        keys.retain(|candidate| *candidate != key);
        if keys.is_empty() {
            index.remove(at);
        }
    }
}

impl Cache {
    pub(super) fn insert(&mut self, read: Read) {
        // bytes becomes available only after poll_native_pointer_reads has
        // checked canonical completion and consumed the physical read ticket.
        // Keep only scalar payloads, with their ORIGINAL frozen copy lineage.
        if !matches!(read.span.size, 4 | 8)
            || read.relocated
            || read.copies.is_none()
            || read.pending.is_some()
            || read.payload().is_none()
        {
            return;
        }
        let key = (read.cut, read.address, read.span.size);
        self.remove(key);
        while self.entries.len() >= LIMIT {
            let Some((old, order)) = self.order.pop_front() else {
                return;
            };
            if self
                .entries
                .get(&old)
                .is_some_and(|entry| entry.order == order)
            {
                self.remove(old);
                self.evicted += 1;
            }
        }
        self.next = self.next.wrapping_add(1);
        self.physical
            .entry((read.span.serial, read.span.offset))
            .or_default()
            .push(key);
        if let Some(address) = read.span.cpu_address {
            self.cpu.entry(address).or_default().push(key);
        }
        self.bytes += read.span.size as usize;
        self.entries.insert(
            key,
            Entry {
                read,
                order: self.next,
            },
        );
        self.order.push_back((key, self.next));
        // Invalidated/replaced entries leave harmless FIFO tombstones. Bound
        // those too, with amortised maintenance rather than a per-copy walk.
        if self.order.len() > 2 * LIMIT {
            self.order.retain(|(key, order)| {
                self.entries
                    .get(key)
                    .is_some_and(|entry| entry.order == *order)
            });
        }
    }

    fn remove(&mut self, key: Key) {
        let Some(entry) = self.entries.remove(&key) else {
            return;
        };
        let span = entry.read.span;
        self.bytes -= span.size as usize;
        unindex(&mut self.physical, &(span.serial, span.offset), key);
        if let Some(address) = span.cpu_address {
            unindex(&mut self.cpu, &address, key);
        }
    }

    pub(super) fn copied(
        &mut self,
        copies: &[(Span, &[u8])],
        before: &Versions,
        after: &Versions,
    ) -> Result<(), Error> {
        let mut affected = Vec::new();
        for &(span, _) in copies {
            if span.size == 0 {
                continue;
            }
            // Retained reads are at most eight bytes. These indexes visit only
            // starts that can overlap a real physical copy or its CPU alias.
            let lo = span.offset.saturating_sub(MAX_BYTES - 1);
            let hi = span.offset.saturating_add(span.size);
            for (_, keys) in self.physical.range((span.serial, lo)..(span.serial, hi)) {
                affected.extend(keys.iter().copied());
            }
            if let Some(address) = span.cpu_address {
                for (_, keys) in self
                    .cpu
                    .range(address.saturating_sub(MAX_BYTES - 1)..address.saturating_add(span.size))
                {
                    affected.extend(keys.iter().copied());
                }
            }
        }
        affected.sort_unstable();
        affected.dedup();
        for key in affected {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            // Versions are exact intervals, so a disjoint copy cannot change
            // a retained word's lineage. Overlaps use the same byte-equality,
            // original-before-version and alias rules as active commands.
            if !entry.read.copied(copies, before, after)? {
                self.remove(key);
                self.invalidated += 1;
            }
        }
        Ok(())
    }

    fn promoted(&mut self) {
        self.promotions += 1;
        if self.promotions.is_power_of_two() {
            eprintln!(
                "nvn: completed scalar reuse promotions={} rejected={} copy_invalidated={} evicted={} retained={} payload_bytes={}; original queued cut, mapping, native content and copy lineage retained; promoted into current command before use",
                self.promotions,
                self.rejected,
                self.invalidated,
                self.evicted,
                self.entries.len(),
                self.bytes,
            );
        }
    }
}

impl Reads {
    pub(super) fn bytes<const N: usize>(
        &self,
        executor: &Executor,
        runtime: &Runtime,
        range: Range,
        caller: Caller,
    ) -> Result<Option<[u8; N]>, Error> {
        let Some(command) = executor.command_cursor else {
            return Ok(None);
        };
        let observe = |event: Option<Event>, cut| {
            if let Some(trace) = &self.trace {
                let mut trace = trace.borrow_mut();
                if trace.selected(command) {
                    let event = event.unwrap_or_else(|| trace.miss(range, cut));
                    trace.record(caller, event, command, range, cut);
                }
            }
        };
        if let Some(read) = self
            .commands
            .borrow()
            .get(&command)
            .and_then(|reads| reads.get(&(range.address, range.size)))
        {
            // An existing pending/stale dependency keeps its original restart
            // path. A retained value must not replace it halfway through prep.
            let cut = queued_cut(runtime)?;
            let bytes = if executor.native_pointer_read_current(runtime, read, cut)? {
                read.payload().and_then(|bytes| bytes.try_into().ok())
            } else {
                None
            };
            observe(
                Some(if bytes.is_some() {
                    Event::CommandReady
                } else {
                    Event::CommandUnavailable
                }),
                cut,
            );
            if bytes.is_some()
                && let Some(trace) = &self.trace
                && let Some(issued) = read.issued.take()
            {
                trace.borrow_mut().observed(command, read, issued);
            }
            return Ok(bytes);
        }
        if N == 8
            && matches!(caller, Caller::ShaderMemory)
            && let Some(bytes) = self.relocated(executor, runtime, command, range)?
        {
            return Ok(Some(
                bytes.as_slice().try_into().map_err(|_| Error::Argument)?,
            ));
        }
        let mut cache = self.retained.borrow_mut();
        if cache.entries.is_empty() {
            observe(None, None);
            return Ok(None);
        }
        let Some(cut) = queued_cut(runtime)? else {
            observe(None, None);
            return Ok(None);
        };
        let key = (cut, range.address, range.size);
        let Some(entry) = cache.entries.get(&key) else {
            observe(None, Some(cut));
            return Ok(None);
        };
        if !executor.native_pointer_read_current(runtime, &entry.read, Some(cut))? {
            observe(Some(Event::RetainedRejected), Some(cut));
            cache.remove(key);
            cache.rejected += 1;
            return Ok(None);
        }
        let Some(bytes) = entry.read.payload().and_then(|bytes| bytes.try_into().ok()) else {
            return Ok(None);
        };
        let read = entry.promote();
        // Register this dependency BEFORE returning the observed value. The
        // ordinary direct-input exclusions and copy-triggered whole-operation
        // restart must see it, just as if this command performed the readback.
        self.commands
            .borrow_mut()
            .entry(command)
            .or_default()
            .insert((range.address, range.size), read);
        cache.promoted();
        observe(Some(Event::RetainedHit), Some(cut));
        Ok(Some(bytes))
    }
}
