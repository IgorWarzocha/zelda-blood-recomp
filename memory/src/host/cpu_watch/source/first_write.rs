//! A synchronous first-write cut may lend the exact seed captured at that cut.
//! It owns no bytes. The original GPU seed ledger must nominate the witness.
use super::*;
use std::sync::atomic::Ordering;

impl HostMap {
    pub(crate) fn promote_cpu_source_pilot(
        &mut self,
        range: Range<u64>,
        maximum_bytes: u64,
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
        if !guard.is_active() || history.overlaps(start, end) {
            return None;
        }
        match history.sync.promote_source_pilot(
            guard.fd(false),
            guard.fd(true),
            start..end,
            maximum_bytes,
        ) {
            Ok(true) => (),
            Ok(false) => return None,
            Err(error) => {
                eprintln!("memory: raw seed first-write promotion declined: {error}");
                return None;
            }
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
        self.has_cpu_source_receipts = true;
        let valid = Arc::new(AtomicBool::new(true));
        history.sync.bind_source_pilot(&valid);
        history
            .sync
            .subscribe_source_ranges(vec![(start, end)], &valid);
        let source = CpuSourceBytes {
            mapping,
            start: range.start,
            end: range.end,
        };
        Some((source, source.stamp(&range, Some(valid))))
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
