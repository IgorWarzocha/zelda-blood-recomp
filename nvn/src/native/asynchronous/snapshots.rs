//! Shared visibility state and exact GPU mutation/source-version publication.
mod admission;
mod checkpoint;
mod closure;
mod content;
mod event_metadata;
mod events;
mod index;
mod packet;
mod pending;
mod provenance;
mod renewal;
mod roots;
pub(in crate::native) use roots::{
    NativeRoot, NativeRootFallback, NativeRootProof, NativeRootSelection, NativeRootSnapshot,
    cpu_owned_root_bank,
};
pub(in crate::native) mod root_receipt;
mod source;
pub(super) mod storage;
pub(in crate::native) use storage::StorageFailures;
mod uniforms;
mod version_batch;
use super::*;
use renewal::CpuProof;
use source::SourceSlice;
#[derive(Default)]
pub(super) struct Visibility {
    pending_sources: crate::native::replay::storage_fault::PendingSources,
    epoch: u64,
    // Physical publication epoch plus logical guest job which recorded it.
    writes: Vec<crate::native::provenance::Mutation>,
    producers: HashMap<u64, crate::native::provenance::Writers>,
    // Current GPU mutation intervals per live physical backing. Disjoint
    // neighbours do not invalidate a source; this is not mutation history.
    texture_sources: HashMap<u64, crate::native::range_versions::Versions>,
    // Native bytes change at producers, not when the same buffer result is
    // copied into canonical RAM by its checked completion.
    native_content: HashMap<u64, crate::native::range_versions::Versions>,
    // Only physical canonical publication changes a CPU source baseline.
    // Recording GPU ownership must not erase CPU delta comparison history.
    canonical_sources: HashMap<u64, crate::native::range_versions::Versions>,
    pub(super) active: Option<Packet>,
    cpu_epoch: u64,
    events: HashMap<u64, u64>,
    gpu_events: HashMap<u64, ReplayEpoch>,
    owners: HashMap<u64, u64>,
}
#[derive(Default)]
pub(super) struct Packet {
    pub(super) ticket: u64,
    epoch: u64,
    // Reconciliation progress is independent of capture provenance/history retention.
    applied_epoch: u64,
    cpu_epoch: u64,
    native_input_lifetime: std::sync::Arc<()>,
    ranges: Vec<Snapshot>,
    index: index::Index,
    missing_storage: StorageFailures,
    native_roots: roots::Roots,
    target_checkpoint: Option<std::sync::Arc<checkpoint::Checkpoint>>,
}

#[derive(Clone)]
// Value-only scope for one queued CPU-acquire generation. Weak handles retain
// neither the packet nor its captures and convey no CPU/GPU ownership.
pub(in crate::native) struct NativeInputCut {
    key: (u64, u64),
    lifetime: std::sync::Weak<()>,
}

impl NativeInputCut {
    pub(in crate::native) fn key(&self) -> (u64, u64) {
        self.key
    }
    pub(in crate::native) fn alive(&self) -> bool {
        self.lifetime.strong_count() != 0
    }
    pub(in crate::native) fn same(&self, other: &Self) -> bool {
        self.key == other.key && std::sync::Weak::ptr_eq(&self.lifetime, &other.lifetime)
    }
}

#[derive(Clone)]
struct Snapshot {
    serial: u64,
    offset: u64,
    bytes: SourceSlice,
    invalid: Vec<std::ops::Range<usize>>,
    cpu_changed: Vec<std::ops::Range<usize>>,
    canonical_version: u64,
    cpu_proof: Option<CpuProof>,
    last_invalidation: Option<crate::native::provenance::Invalidation>,
    first_full_invalidation: Option<crate::native::provenance::Invalidation>,
}

#[derive(Clone)]
pub(in crate::native) struct CapturedInputPart {
    pub output: std::ops::Range<u64>,
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub offset: usize,
    // Exact CPU value changes observed between captures with unchanged
    // canonical publication version, after an older guest job's GPU producer.
    pub cpu_changed: bool,
    // Immutable fault-checked native output, not CPU overwrite authority.
    pub completed_gpu: bool,
}

impl Snapshot {
    fn invalidate(
        &mut self,
        offset: u64,
        size: u64,
        preserve_cpu_changes: bool,
        cause: crate::native::provenance::Invalidation,
    ) {
        let lo = self.offset.max(offset);
        let hi = (self.offset + self.bytes.len() as u64).min(offset.saturating_add(size));
        if lo < hi {
            let before = self.invalid.len();
            let range = (lo - self.offset) as usize..(hi - self.offset) as usize;
            let mut at = range.start;
            for changed in self.cpu_changed.iter().filter(|_| preserve_cpu_changes) {
                if changed.end <= at || changed.start >= range.end {
                    continue;
                }
                if at < changed.start {
                    self.invalid.push(at..changed.start.min(range.end));
                }
                at = at.max(changed.end).min(range.end);
            }
            if at < range.end {
                self.invalid.push(at..range.end);
            }
            let affected = self.invalid.len() != before;
            self.invalid.sort_unstable_by_key(|r| r.start);
            let mut merged: Vec<std::ops::Range<usize>> = Vec::with_capacity(self.invalid.len());
            for range in self.invalid.drain(..) {
                if let Some(last) = merged.last_mut() {
                    if range.start <= last.end {
                        last.end = last.end.max(range.end);
                        continue;
                    }
                }
                merged.push(range);
            }
            self.invalid = merged;
            if affected {
                self.last_invalidation = Some(cause.clone());
            }
            if affected
                && self.first_full_invalidation.is_none()
                && matches!(self.invalid.as_slice(), [r] if r.start == 0 && r.end == self.bytes.len())
            {
                self.first_full_invalidation = Some(cause);
            }
        }
    }
}
impl Visibility {
    fn written(
        &mut self,
        aliases: &[crate::native::virtual_pool::Span],
        source_ticket: Option<u64>,
        kind: &'static str,
    ) -> Result<(), Error> {
        self.published(aliases, source_ticket, kind, true)
    }

    fn published(
        &mut self,
        aliases: &[crate::native::virtual_pool::Span],
        source_ticket: Option<u64>,
        kind: &'static str,
        changes_native_content: bool,
    ) -> Result<(), Error> {
        // Canonical completion can run while another job records. It is NOT
        // that active job's producer. Its already-recorded GPU results cannot
        // supersede proven newer CPU deltas simply because publication is late.
        // Missing provenance retains ordinary invalidation, never an invented
        // "older producer" permission to keep CPU overwrite authority.
        self.invalidated_by(
            aliases,
            source_ticket.unwrap_or(u64::MAX),
            kind,
            None,
            changes_native_content,
        )?;
        version_batch::apply(aliases, self.epoch, |serial, updates| {
            self.canonical_sources
                .entry(serial)
                .or_default()
                .write_sorted(updates)
        })
    }

    /// Ordered GPU content invalidates captured CPU inputs immediately, but
    /// this does not claim that canonical guest bytes have been written back.
    fn invalidated(
        &mut self,
        aliases: &[crate::native::virtual_pool::Span],
        producer: std::sync::Arc<crate::native::provenance::Producer>,
    ) -> Result<(), Error> {
        let ticket = self.active.as_ref().map_or(u64::MAX, |p| p.ticket);
        self.record_producer(aliases, producer.clone(), "buffer-declared-write", &[]);
        self.invalidated_by(
            aliases,
            ticket,
            "recorded-buffer-write",
            Some(producer),
            true,
        )
    }

    fn invalidated_by(
        &mut self,
        aliases: &[crate::native::virtual_pool::Span],
        ticket: u64,
        kind: &'static str,
        producer: Option<std::sync::Arc<crate::native::provenance::Producer>>,
        changes_native_content: bool,
    ) -> Result<(), Error> {
        self.epoch = self.epoch.checked_add(1).ok_or(Error::Argument)?;
        let epoch = self.epoch;
        version_batch::apply(aliases, epoch, |serial, updates| {
            if changes_native_content {
                self.native_content
                    .entry(serial)
                    .or_default()
                    .write_sorted(updates)?;
            }
            self.texture_sources
                .entry(serial)
                .or_default()
                .write_sorted(updates)
        })?;
        for alias in aliases {
            let event = crate::native::provenance::Mutation {
                epoch,
                ticket,
                serial: alias.serial,
                offset: alias.offset,
                size: alias.size,
                kind,
                producer: producer.as_ref().map(std::sync::Arc::downgrade),
            };
            if let Some(packet) = &mut self.active {
                packet.apply_mutation(&event);
            }
            self.writes.push(event);
        }
        // All aliases of an epoch must be applied before recording progress.
        if let Some(packet) = &mut self.active {
            packet.applied_epoch = epoch;
        }
        Ok(())
    }
}
impl Runtime {
    /// Publish one completed canonical mutation batch. Alias discovery is per
    /// backing batch, not per changed byte/page; gaps remain unmodified and do
    /// not invalidate unrelated source ranges. All intervals share one epoch.
    pub(in crate::native) fn note_gpu_write_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        self.note_write_ranges(serial, ranges, true)
    }

    fn note_write_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
        changes_native_content: bool,
    ) -> Result<(), Error> {
        let aliases = self.gpu_write_range_aliases(serial, ranges)?;
        if aliases.is_empty() {
            return Ok(());
        }
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .published(
                &aliases,
                self.canonical_source_ticket,
                if self.canonical_completion {
                    "canonical-completion"
                } else if self.replay_recording {
                    "canonical-replay-write"
                } else {
                    "canonical-host-write"
                },
                changes_native_content,
            )
    }

    pub(in crate::native) fn invalidate_gpu_uniform_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
        producer: std::sync::Arc<crate::native::provenance::Producer>,
    ) -> Result<(), Error> {
        let aliases = self.gpu_write_range_aliases(serial, ranges)?;
        if aliases.is_empty() {
            return Ok(());
        }
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .invalidated(&aliases, producer)
    }

    fn gpu_write_range_aliases(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<Vec<crate::native::virtual_pool::Span>, Error> {
        let mut ranges = ranges
            .iter()
            .filter(|(_, size)| *size != 0)
            .map(|&(start, size)| Ok((start, start.checked_add(size).ok_or(Error::Argument)?)))
            .collect::<Result<Vec<_>, Error>>()?;
        if ranges.is_empty() {
            return Ok(Vec::new());
        }
        ranges.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (lo, hi) in ranges {
            if let Some(last) = merged.last_mut().filter(|last| lo <= last.1) {
                last.1 = last.1.max(hi);
            } else {
                merged.push((lo, hi));
            }
        }
        let start = merged[0].0;
        let end = merged.last().ok_or(Error::Argument)?.1;
        let source = self
            .pool_catalog()?
            .storage_span(serial, start, end - start)?;
        let aliases = self.gpu_write_alias_spans(serial, start, end - start)?;
        let mut clipped = Vec::new();
        for alias in aliases {
            let relative = match (source.cpu_address, alias.cpu_address) {
                (Some(base), Some(address)) => address.checked_sub(base).ok_or(Error::Argument)?,
                (None, None) if alias.serial == serial => {
                    alias.offset.checked_sub(start).ok_or(Error::Argument)?
                }
                _ => return Err(Error::Argument),
            };
            let alias_start = start.checked_add(relative).ok_or(Error::Argument)?;
            let alias_end = alias_start.checked_add(alias.size).ok_or(Error::Argument)?;
            for &(lo, hi) in &merged {
                let lo = lo.max(alias_start);
                let hi = hi.min(alias_end);
                if lo < hi {
                    let delta = lo - alias_start;
                    clipped.push(crate::native::virtual_pool::Span {
                        offset: alias.offset.checked_add(delta).ok_or(Error::Argument)?,
                        size: hi - lo,
                        cpu_address: alias.cpu_address.map(|address| address + delta),
                        ..alias
                    });
                }
            }
        }
        if clipped.is_empty() {
            return Err(Error::Argument);
        }
        Ok(clipped)
    }

    pub(in crate::native) fn texture_source_version(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        let versions = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .texture_sources
            .get(&serial)
            .cloned();
        versions.as_ref().map_or(Ok(0), |v| v.version(offset, size))
    }

    pub(in crate::native) fn retire_texture_source_versions(
        &self,
        serial: u64,
    ) -> Result<(), Error> {
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        visibility.texture_sources.remove(&serial);
        visibility.native_content.remove(&serial);
        visibility.canonical_sources.remove(&serial);
        visibility.producers.remove(&serial);
        Ok(())
    }

    pub(in crate::native) fn canonical_source_version(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        let versions = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .canonical_sources
            .get(&serial)
            .cloned();
        versions.as_ref().map_or(Ok(0), |v| v.version(offset, size))
    }
}
