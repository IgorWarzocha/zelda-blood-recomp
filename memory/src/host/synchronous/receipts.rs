//! Weak, page-rounded receipt subscribers owned by the broker's history lock.
use super::{Synchronous, merge};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(super) use range_watch::Readers;

impl Synchronous {
    pub(in crate::host) fn source_ranges_supported(&self, ranges: &[(u64, u64)]) -> bool {
        ranges.iter().all(|&(lo, hi)| self.covers(lo, hi))
    }

    pub(in crate::host) fn subscribe_source_ranges(
        &mut self,
        mut ranges: Vec<(u64, u64)>,
        valid: &Arc<AtomicBool>,
    ) {
        merge(&mut ranges);
        for (start, end) in ranges {
            self.source_readers.subscribe(start, end - start, valid);
        }
    }

    pub(in crate::host) fn invalidate_source_receipts(&self, start: u64, end: u64) -> bool {
        self.invalidate_source_receipts_for(start, end, "mapping-or-watch")
    }

    pub(in crate::host) fn invalidate_source_receipts_for(
        &self,
        start: u64,
        end: u64,
        reason: &'static str,
    ) -> bool {
        let expired = self.source_readers.invalidate(start, end - start);
        if expired {
            self.note_source_pilot_expired(start, end, reason);
        }
        expired
    }

    pub(super) fn expire_first_write(&self, start: u64, end: u64) {
        if self.invalidate_source_receipts_for(start, end, "synchronous-write-grant") {
            static EXPIRED: AtomicU64 = AtomicU64::new(0);
            let count = EXPIRED.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!("memory: synchronous CPU first-write source receipt expirations={count}");
            }
        }
    }

    pub(in crate::host) fn clear_source_receipts(&mut self) {
        self.source_readers = Default::default();
    }
}
