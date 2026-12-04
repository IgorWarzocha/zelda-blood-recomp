//! A synchronous first-write cut may lend the exact seed captured at that cut.
//! It owns no bytes. The original GPU seed ledger must nominate the witness.
use super::*;
use std::sync::atomic::Ordering;

/// An exact registration owner, not a content or permission proof.
#[derive(Clone)]
pub struct CpuSourceLease(Arc<AtomicBool>);

impl CpuSourceLease {
    pub(super) fn from_witness(witness: Arc<AtomicBool>) -> Self {
        Self(witness)
    }

    pub fn is_valid(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

impl HostMap {
    pub(crate) fn promote_cpu_source(
        &mut self,
        range: Range<u64>,
    ) -> Option<(CpuSourceBytes<'_>, CpuSourceStamp)> {
        if range.is_empty() {
            return None;
        }
        let (start, len) = checkpoint::pages(range.start, range.end).ok()?;
        let end = start + len;
        let (index, first, count) = self.find_span(start, len).ok()?;
        let mapping = &self.maps[index];
        if !mapping.native
            || mapping.shared.is_none()
            || mapping.watch_failed
            || !mapping.state.allow(first, count, true)
            || self.pinned_overlap(start, len)
        {
            return None;
        }
        let guard = self.cpu_guard()?;
        let mut history = guard.state().ok()?;
        if !guard.is_active() || !history.can_migrate(start, end) {
            return None;
        }
        let valid = Arc::new(AtomicBool::new(true));
        if !history
            .sync
            .promote_source(guard.fd(false), guard.fd(true), start..end, &valid)
        {
            return None;
        }
        // The async-to-sync registration gap may have admitted stores. Burn
        // every old source proof before issuing the new stamp. The broker
        // cannot grant the next write between protection and subscription.
        history.sync.invalidate_source_receipts(start, end);
        let mapping = &mut self.maps[index];
        mapping.cpu_written_range(first, count);
        mapping.set_dirty(first, count, true);
        mapping.change_cpu_topology();
        mapping.note_source_receipt(start, end);
        mapping.has_watched_pages = true;
        self.has_cpu_source_receipts = true;
        history
            .sync
            .subscribe_source_ranges(vec![(start, end)], &valid);
        guard.mark_watched_range(start, end);
        guard.set_has_cpu_source_receipts(true);
        guard.sync_fast_readers();
        let source = CpuSourceBytes {
            mapping,
            start: range.start,
            end: range.end,
        };
        Some((source, source.stamp(&range, Some(valid))))
    }

    pub(crate) fn retire_cpu_source(
        &mut self,
        range: &Range<u64>,
        lease: &CpuSourceLease,
    ) -> Option<u64> {
        lease.0.store(false, Ordering::Release);
        let (start, len) = checkpoint::pages(range.start, range.end).ok()?;
        let end = start + len;
        let (index, _, _) = self.find_span(start, len).ok()?;
        let guard = self.cpu_guard().filter(|guard| guard.is_active())?;
        let mut history = guard.state().ok()?;
        let gaps = history.sync.source_demotions(&(start..end), &lease.0)?;
        if gaps
            .iter()
            .any(|&(lo, hi)| !history.can_migrate(lo, hi) || self.pinned_overlap(lo, hi - lo))
        {
            return None;
        }
        let cost_ns =
            history
                .sync
                .release_source(guard.fd(false), guard.fd(true), start..end, &gaps);
        let mapping = &mut self.maps[index];
        for &(lo, hi) in &gaps {
            let first = ((lo - mapping.addr) / PAGE_SIZE) as usize;
            let count = ((hi - lo) / PAGE_SIZE) as usize;
            // The registration gap admits CPU writes before async re-arm.
            mapping.cpu_written_range(first, count);
            mapping.set_dirty(first, count, true);
        }
        if !gaps.is_empty() {
            mapping.change_cpu_topology();
        }
        Some(cost_ns)
    }

    pub(crate) fn reuse_cpu_source_first_write(
        &self,
        range: &Range<u64>,
        original: &CpuSourceStamp,
    ) -> Option<CpuSourceBytes<'_>> {
        if original.addr != range.start || original.len != range.end - range.start {
            return None;
        }
        let valid = original.first_write.as_ref()?;
        let (index, _) = self.locate(range.start)?;
        let mapping = &self.maps[index];
        // Remap, permission changes, canonical stores, pin grants and GPU
        // guard arming revoke before effects. Broker revocation precedes
        // writable PTE admission. This Acquire is the new observation cut,
        // not a guarantee about native writes after that cut.
        if mapping.watch_failed || !Arc::ptr_eq(&mapping.identity, &original.native.identity) {
            return None;
        }
        self.cpu_guard()
            .filter(|guard| guard.is_active())?
            .check_healthy()
            .ok()?;
        if !valid.load(Ordering::Acquire) {
            return None;
        }
        Some(CpuSourceBytes {
            mapping,
            start: range.start,
            end: range.end,
        })
    }
}
