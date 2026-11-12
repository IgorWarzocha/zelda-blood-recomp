//! Shared visibility state and exact GPU mutation/source-version publication.
mod events;
mod pending;
mod provenance;
mod renewal;
mod source;
pub(super) mod storage;
mod uniforms;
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
    cpu_epoch: u64,
    ranges: Vec<Snapshot>,
    missing_storage: Vec<(crate::native::replay::Range, Error)>,
    pub(super) native_roots: Vec<NativeRoot>,
}

#[derive(Clone, Copy)]
pub(in crate::native) struct NativeRoot {
    pub program: u64,
    pub stage: usize,
    pub range: crate::native::replay::Range,
    pub access: u32,
    pub captured_cpu: bool,
    pub declared: bool,
}

impl Runtime {
    pub(in crate::native) fn queued_native_roots(
        &self,
        program: u64,
        stage: usize,
    ) -> Result<Vec<NativeRoot>, Error> {
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        Ok(visibility.active.as_ref().map_or_else(Vec::new, |packet| {
            packet
                .native_roots
                .iter()
                .filter(|root| root.program == program && root.stage == stage)
                .copied()
                .collect()
        }))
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
impl Packet {
    fn storage_unavailable(&mut self, range: crate::native::replay::Range, error: Error) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static MISSING: AtomicU64 = AtomicU64::new(0);
        let n = MISSING.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: queued buffer candidate unavailable count={n} address={:#x} size={:#x}; retained failure defers to actual resource selection, guarded alternatives still require an executed GPU fault: {error:?}",
                range.address, range.size
            );
        }
        self.missing_storage.push((range, error));
    }

    pub(super) fn retained_len(&self, sources: &mut std::collections::HashSet<usize>) -> usize {
        self.ranges
            .iter()
            .map(|r| {
                let source = std::sync::Arc::as_ptr(&r.bytes.bytes) as usize;
                (r.invalid.len() + r.cpu_changed.len())
                    * std::mem::size_of::<std::ops::Range<usize>>()
                    + if sources.insert(source) {
                        r.bytes.bytes.len()
                    } else {
                        0
                    }
            })
            .sum()
    }

    pub(super) fn epoch(&self) -> u64 {
        self.epoch
    }
    pub(super) fn len(&self) -> usize {
        self.ranges.iter().map(|r| r.bytes.len()).sum()
    }
}
fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.saturating_add(m) && b < a.saturating_add(n)
}
impl Visibility {
    fn written(
        &mut self,
        aliases: &[crate::native::virtual_pool::Span],
        source_ticket: Option<u64>,
        kind: &'static str,
    ) -> Result<(), Error> {
        // Canonical completion can run while another job records. It is NOT
        // that active job's producer. Its already-recorded GPU results cannot
        // supersede proven newer CPU deltas simply because publication is late.
        // Missing provenance retains ordinary invalidation, never an invented
        // "older producer" permission to keep CPU overwrite authority.
        self.invalidated_by(aliases, source_ticket.unwrap_or(u64::MAX), kind, None)?;
        for alias in aliases {
            self.canonical_sources
                .entry(alias.serial)
                .or_default()
                .write(alias.offset, alias.size, self.epoch)?;
        }
        Ok(())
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
        self.invalidated_by(aliases, ticket, "recorded-buffer-write", Some(producer))
    }

    fn invalidated_by(
        &mut self,
        aliases: &[crate::native::virtual_pool::Span],
        ticket: u64,
        kind: &'static str,
        producer: Option<std::sync::Arc<crate::native::provenance::Producer>>,
    ) -> Result<(), Error> {
        self.epoch = self.epoch.checked_add(1).ok_or(Error::Argument)?;
        let epoch = self.epoch;
        for alias in aliases {
            self.texture_sources
                .entry(alias.serial)
                .or_default()
                .write(alias.offset, alias.size, epoch)?;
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
                for range in &mut packet.ranges {
                    if range.serial == alias.serial
                        && overlaps(
                            range.offset,
                            range.bytes.len() as u64,
                            alias.offset,
                            alias.size,
                        )
                    {
                        range.invalidate(
                            alias.offset,
                            alias.size,
                            ticket < packet.ticket,
                            event.facts(),
                        );
                    }
                }
            }
            self.writes.push(event);
        }
        Ok(())
    }
}
impl Runtime {
    pub(in crate::native) fn note_gpu_write(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        self.note_gpu_write_ranges(serial, &[(offset, size)])
    }

    /// Publish one completed canonical mutation batch. Alias discovery is per
    /// backing batch, not per changed byte/page; gaps remain unmodified and do
    /// not invalidate unrelated source ranges. All intervals share one epoch.
    pub(in crate::native) fn note_gpu_write_ranges(
        &self,
        serial: u64,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let aliases = self.gpu_write_range_aliases(serial, ranges)?;
        if aliases.is_empty() {
            return Ok(());
        }
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .written(
                &aliases,
                self.canonical_source_ticket,
                if self.canonical_completion {
                    "canonical-completion"
                } else if self.replay_recording {
                    "canonical-replay-write"
                } else {
                    "canonical-host-write"
                },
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
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        visibility
            .texture_sources
            .get(&serial)
            .map_or(Ok(0), |v| v.version(offset, size))
    }

    pub(in crate::native) fn prune_texture_source_versions(&self) -> Result<(), Error> {
        let live = self.live_pool_serials()?;
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        visibility
            .texture_sources
            .retain(|serial, _| live.contains(serial));
        visibility
            .canonical_sources
            .retain(|serial, _| live.contains(serial));
        visibility
            .producers
            .retain(|serial, _| live.contains(serial));
        Ok(())
    }

    pub(in crate::native) fn canonical_source_version(
        &self,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<u64, Error> {
        self.asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?
            .canonical_sources
            .get(&serial)
            .map_or(Ok(0), |v| v.version(offset, size))
    }
}
