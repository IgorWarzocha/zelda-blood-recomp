//! Unknown GPU-selected CPU targets consume their retained page generation.
use super::*;

impl Runtime {
    fn historical_cpu_intersections(&self, spans: &[Span]) -> Result<Vec<Span>, Error> {
        if spans.is_empty() {
            return Ok(Vec::new());
        }
        let metadata = self.captured_gpu_metadata_ownership()?;
        let mut excluded = Vec::new();
        let mut base = 0;
        for span in spans {
            let address = span.cpu_address.ok_or(Error::Argument)?;
            let end = address.checked_add(span.size).ok_or(Error::Argument)?;
            for &(lo, hi) in &metadata {
                let lo = address.max(lo);
                let hi = end.min(hi);
                if lo < hi {
                    excluded.push(base + lo - address..base + hi - address);
                }
            }
            base += span.size;
        }
        for owner in self.asynchronous.writers.buffer_owner_snapshot()? {
            excluded.extend(owner.cpu_generation_exclusions(spans)?);
        }
        excluded.sort_unstable_by_key(|range| range.start);
        let mut owned: Vec<std::ops::Range<u64>> = Vec::new();
        for range in excluded {
            if let Some(last) = owned.last_mut().filter(|last| range.start <= last.end) {
                last.end = last.end.max(range.end);
            } else {
                owned.push(range);
            }
        }
        let mut result = Vec::new();
        let mut base = 0;
        for span in spans {
            let end = base + span.size;
            let mut at = base;
            let first = owned.partition_point(|range| range.end <= base);
            for cut in owned[first..]
                .iter()
                .take_while(|range| range.start < end)
                .cloned()
                .chain(std::iter::once(end..end))
            {
                let hi = cut.start.min(end);
                if at < hi {
                    result.push(Span {
                        offset: span.offset + at - base,
                        size: hi - at,
                        cpu_address: span.cpu_address.map(|address| address + at - base),
                        ..*span
                    });
                }
                at = at.max(cut.end).min(end);
            }
            base = end;
        }
        Ok(result)
    }

    pub(in crate::native) fn queued_native_pool_range(
        &self,
        address: u64,
    ) -> Result<Option<Range>, Error> {
        let Ok(Some(pool)) = self.probe_gpu_pool(address) else {
            return Ok(None);
        };
        let visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(checkpoint) = visibility
            .active
            .as_ref()
            .and_then(|packet| packet.target_checkpoint.as_ref())
        else {
            return Ok(None);
        };
        if !matches!(&checkpoint.capture, Capture::History(_)) || !checkpoint.contains(pool) {
            return Ok(None);
        }
        Ok(Some(Range {
            address: pool.base,
            size: pool.size,
        }))
    }

    pub(in crate::native) fn capture_queued_cpu_generation(
        &self,
        range: Range,
    ) -> Result<bool, Error> {
        self.capture_historical_queued_target(range)
            .map(|available| available.unwrap_or(false))
    }

    pub(in crate::native) fn prepare_native_pool_generations(
        &self,
        pool: PoolInfo,
    ) -> Result<(), Error> {
        if pool.flags & 0x309 != 0 {
            return Ok(());
        }
        let Some(base) = pool.cpu_base else {
            return Ok(());
        };
        if let Err(error) = self
            .memory
            .lock()
            .map_err(|_| Error::Argument)?
            .prepare_read_generations(&[(::memory::GuestAddr::new(base), pool.size)])
        {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!(
                "nvn: imported-pool native generation tracking unavailable: {error:?}; deferred CPU targets retain checked checkpoint/GPU alternatives and executed guards"
            ));
        }
        Ok(())
    }

    pub(super) fn cpu_generation_scopes(
        &self,
        pools: &[PoolInfo],
        mut owned: Vec<(u64, u64)>,
    ) -> Result<Vec<(::memory::GuestAddr, u64)>, Error> {
        owned.sort_unstable();
        let mut merged: Vec<(u64, u64)> = Vec::new();
        for (start, end) in owned {
            if let Some(last) = merged.last_mut().filter(|last| start <= last.1) {
                last.1 = last.1.max(end);
            } else if start < end {
                merged.push((start, end));
            }
        }
        let owned = merged;
        let mut scopes = Vec::new();
        for pool in pools {
            let base = pool.cpu_base.ok_or(Error::Argument)?;
            let end = base.checked_add(pool.size).ok_or(Error::Argument)?;
            let mut at = base;
            let first = owned.partition_point(|range| range.1 <= base);
            for &(lo, hi) in &owned[first..] {
                if lo >= end {
                    break;
                }
                if at < lo {
                    scopes.push((::memory::GuestAddr::new(at), lo.min(end) - at));
                }
                at = at.max(hi).min(end);
            }
            if at < end {
                scopes.push((::memory::GuestAddr::new(at), end - at));
            }
        }
        Ok(scopes)
    }

    pub(in crate::native::asynchronous::snapshots) fn capture_historical_queued_target(
        &self,
        range: Range,
    ) -> Result<Option<bool>, Error> {
        let pool = self.gpu_pool(range.address)?;
        let spans = self.gpu_spans(range.address, range.size)?;
        let (ticket, cpu_epoch, layout, checkpoint, gaps) = {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            let Some(packet) = &visibility.active else {
                return Ok(None);
            };
            let Some(checkpoint) = packet.target_checkpoint.clone() else {
                return Ok(None);
            };
            if !matches!(&checkpoint.capture, Capture::History(_)) {
                return Ok(None);
            }
            if !checkpoint.contains(pool) {
                return Ok(Some(false));
            }
            let mut gaps = Vec::new();
            for &span in &spans {
                for (offset, size) in packet.target_gaps(span) {
                    gaps.push(Span {
                        offset,
                        size,
                        cpu_address: span.cpu_address.map(|base| base + offset - span.offset),
                        ..span
                    });
                }
            }
            (
                packet.ticket,
                packet.cpu_epoch,
                packet.ranges.len(),
                checkpoint,
                gaps,
            )
        };
        if gaps.is_empty() {
            return Ok(Some(true));
        }
        let Capture::History(generation) = &checkpoint.capture else {
            return Err(Error::Argument);
        };
        let mut covered = Vec::new();
        for span in gaps {
            let address = span.cpu_address.ok_or(Error::Argument)?;
            for (start, size) in generation
                .covered_ranges(::memory::GuestAddr::new(address), span.size)
                .map_err(|error| {
                    Error::Unsupported(format!("selected CPU generation scope: {error:?}"))
                })?
            {
                let offset = start.get().checked_sub(address).ok_or(Error::Argument)?;
                covered.push(Span {
                    offset: span.offset + offset,
                    size,
                    cpu_address: Some(start.get()),
                    ..span
                });
            }
        }
        // One current GPU-owned fragment cannot erase the rest of this
        // object's original CPU generation. Materialise independent CPU holes
        // beside their actual GPU complements, then recheck exact ownership.
        let covered = self.historical_cpu_intersections(&covered)?;
        if covered.is_empty() || !self.retained_generation_cpu_owned(&covered)? {
            return Ok(Some(false));
        }
        let mut snapshots = Vec::new();
        for span in &covered {
            let address = span.cpu_address.ok_or(Error::Argument)?;
            let Some(bytes) = generation
                .read_at_capture(::memory::GuestAddr::new(address), span.size)
                .map_err(|error| {
                    Error::Unsupported(format!("selected CPU generation: {error:?}"))
                })?
            else {
                continue;
            };
            if bytes.len() as u64 != span.size {
                return Err(Error::Argument);
            }
            snapshots.push(Snapshot {
                serial: span.serial,
                offset: span.offset,
                bytes: SourceSlice::whole(bytes),
                invalid: Vec::new(),
                cpu_changed: Vec::new(),
                canonical_version: checkpoint
                    .canonical
                    .get(&span.serial)
                    .map_or(Ok(0), |versions| versions.version(span.offset, span.size))?,
                // Historical bytes are immutable input, not a reusable stamp
                // of current CPU memory or authority to override a GPU writer.
                cpu_proof: None,
                last_invalidation: None,
                first_full_invalidation: None,
            });
        }
        if !self
            .gpu_pool(pool.base)
            .is_ok_and(|live| checkpoint.contains(live))
            || !self.retained_generation_cpu_owned(&covered)?
        {
            return Ok(Some(false));
        }
        let mut visibility = self
            .asynchronous
            .visibility
            .lock()
            .map_err(|_| Error::Argument)?;
        let Some(packet) = &visibility.active else {
            return Ok(Some(false));
        };
        if packet.ticket != ticket
            || packet.cpu_epoch != cpu_epoch
            || packet.ranges.len() != layout
            || !packet
                .target_checkpoint
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &checkpoint))
        {
            return Ok(Some(false));
        }
        let first = visibility
            .writes
            .partition_point(|event| event.epoch <= checkpoint.epoch);
        let index = index::Index::build(&snapshots);
        for event in &visibility.writes[first..] {
            for i in index.overlapping(event.serial, event.offset, event.size) {
                snapshots[i].invalidate(event.offset, event.size, false, event.facts());
            }
        }
        let packet = visibility.active.as_mut().ok_or(Error::Argument)?;
        if !snapshots.is_empty() {
            packet.ranges.extend(snapshots);
            packet.index.append(&packet.ranges);
        }
        let available = spans
            .into_iter()
            .all(|span| packet.target_gaps(span).is_empty());
        if available {
            use std::sync::atomic::{AtomicU64, Ordering};
            static RESOLVED: AtomicU64 = AtomicU64::new(0);
            let count = RESOLVED.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: retained native CPU generations resolved_targets={count} ticket={ticket} address={:#x} bytes={}; original pool, CPU-owned capture scope and ordered GPU/canonical mutation proof retained",
                    range.address, range.size
                );
            }
        }
        Ok(Some(available))
    }
}
