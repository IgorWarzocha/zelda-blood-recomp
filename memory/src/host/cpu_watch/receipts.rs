//! Compare the original CPU stamps and subscribe at one protected history cut.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

impl Mapping {
    pub(super) fn note_source_receipt(&mut self, lo: u64, hi: u64) {
        let bounds = &mut self.cpu_receipt_bounds;
        *bounds = Some(bounds.map_or((lo, hi), |(from, to)| (from.min(lo), to.max(hi))));
    }
}

impl HostMap {
    pub(crate) fn subscribe_cpu_write_stamps(
        &mut self,
        stamps: &[CpuWriteStamp],
        valid: &Arc<AtomicBool>,
    ) -> Result<bool, Fail> {
        let Some(guard) = self.cpu_guard().filter(|_| !stamps.is_empty()) else {
            return Ok(false);
        };
        let mut checked = Vec::with_capacity(stamps.len());
        let mut ranges = Vec::with_capacity(stamps.len());
        for stamp in stamps {
            let Ok((index, first, count)) = self.find_span(stamp.addr, stamp.len) else {
                return Ok(false);
            };
            let mapping = &self.maps[index];
            if !mapping.native
                || !Arc::ptr_eq(&mapping.identity, &stamp.identity)
                || !mapping.state.allow(first, count, false)
                || self.pinned_cpu_write(stamp.addr, stamp.len)
            {
                return Ok(false);
            }
            if mapping.watch_failed {
                return Err(Fail {
                    addr: stamp.addr,
                    size: stamp.len,
                });
            }
            checked.push((index, first, count, stamp));
            ranges.push((stamp.addr, stamp.addr + stamp.len));
        }
        let mut history = guard.state().map_err(|_| Fail {
            addr: stamps[0].addr,
            size: stamps[0].len,
        })?;
        if !guard.is_active() || !history.sync.source_ranges_supported(&ranges) {
            return Ok(false);
        }
        // AddressSpace excludes remaps, explicit stores and new writable
        // pins. No broker PTE write grant can interleave harvest, original
        // epoch comparison and registration under this history loan.
        for (&(index, first, count, stamp), &(lo, hi)) in checked.iter().zip(&ranges) {
            let mapping = &mut self.maps[index];
            let dirty = history
                .sync
                .harvest_source_cut(guard.fd(true), lo, hi)
                .map_err(|error| {
                    mapping.watch_failed = true;
                    history
                        .sync
                        .invalidate_source_receipts(mapping.addr, mapping.addr + mapping.len);
                    eprintln!(
                        "memory: synchronous source watch harvest {lo:#x}..{hi:#x} failed: {error}"
                    );
                    Fail {
                        addr: lo,
                        size: hi - lo,
                    }
                })?;
            for (start, end) in dirty {
                let first = ((start - mapping.addr) / PAGE_SIZE) as usize;
                let count = ((end - start) / PAGE_SIZE) as usize;
                mapping.cpu_written_range(first, count);
                mapping.set_dirty(first, count, true);
            }
            if !mapping
                .cpu_epochs
                .unchanged_since(first, count, stamp.clock)
            {
                return Ok(false);
            }
        }
        if !valid.load(Ordering::Acquire) {
            return Ok(false);
        }
        for (&(index, _, _, _), &(lo, hi)) in checked.iter().zip(&ranges) {
            self.maps[index].note_source_receipt(lo, hi);
            self.maps[index].has_watched_pages = true;
            guard.mark_watched_range(lo, hi);
        }
        history.sync.subscribe_source_ranges(ranges, valid);
        self.has_cpu_source_receipts = true;
        guard.set_has_cpu_source_receipts(true);
        guard.sync_fast_readers();
        Ok(true)
    }

    pub(in crate::host) fn invalidate_source_receipts(&self, start: u64, end: u64) {
        self.invalidate_source_receipts_for(start, end, "mapping-or-watch");
    }

    pub(in crate::host) fn invalidate_source_receipts_for(
        &self,
        start: u64,
        end: u64,
        reason: &'static str,
    ) {
        if self.has_cpu_source_receipts {
            self.invalidate_source_receipts_in(
                self.overlapping_maps(start, end),
                start,
                end,
                reason,
            );
        }
    }

    pub(super) fn invalidate_source_receipts_in(
        &self,
        selected: std::ops::Range<usize>,
        start: u64,
        end: u64,
        reason: &'static str,
    ) {
        // AddressSpace serializes this conservative rejection hint with
        // admission. Keep exact readers only in the history owner.
        if self.has_cpu_source_receipts
            && self.maps[selected].iter().any(|mapping| {
                mapping
                    .cpu_receipt_bounds
                    .is_some_and(|(lo, hi)| start < hi && lo < end)
            })
        {
            self.cpu_guard()
                .expect("CPU receipt requires native watch")
                .invalidate_source_receipts(start, end, reason);
        }
    }
}
