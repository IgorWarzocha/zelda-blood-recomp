//! Weak, page-rounded receipt subscribers owned by the broker's history lock.
//!
//! Each range is indexed once under its smallest enclosing binary block.
//! Registration amortizes collection; mutation visits only intersecting blocks
//! at occupied levels and closes exact ranges within those blocks.
use super::{Synchronous, merge};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

struct Reader {
    first: u64,
    last: u64,
    valid: Weak<AtomicBool>,
}

#[derive(Default)]
struct Bucket {
    rows: Vec<Reader>,
    collect_at: usize,
}

impl Bucket {
    fn compact(&mut self) {
        self.rows
            .retain(|r| r.valid.upgrade().is_some_and(|v| v.load(Ordering::Acquire)));
        self.collect_at = self.rows.len().saturating_mul(2).max(16);
    }
}

#[derive(Default)]
pub(super) struct Readers {
    buckets: BTreeMap<(u8, u64), Bucket>,
    levels: u128,
    registrations: usize,
    collect_at: usize,
}

fn block(address: u64, level: u8) -> u64 {
    address.checked_shr(level.into()).unwrap_or(0)
}

impl Readers {
    pub(super) fn subscribe(&mut self, first: u64, size: u64, valid: &Arc<AtomicBool>) {
        if size == 0 {
            return;
        }
        // Also collect old distinct addresses for long-lived global indexes.
        if self.registrations >= self.collect_at.max(1024) {
            self.prune();
        }
        let last = first.saturating_add(size - 1);
        let level = (64 - (first ^ last).leading_zeros()) as u8;
        self.levels |= 1u128 << level;
        let bucket = self
            .buckets
            .entry((level, block(first, level)))
            .or_default();
        if bucket.rows.len() >= bucket.collect_at.max(16) {
            bucket.compact();
        }
        bucket.rows.push(Reader {
            first,
            last,
            valid: Arc::downgrade(valid),
        });
        self.registrations += 1;
    }

    pub(super) fn invalidate(&self, first: u64, size: u64) -> bool {
        if size == 0 {
            return false;
        }
        let mut expired = false;
        let last = first.saturating_add(size - 1);
        let mut levels = self.levels;
        while levels != 0 {
            let level = levels.trailing_zeros() as u8;
            levels &= levels - 1;
            for (_, bucket) in self
                .buckets
                .range((level, block(first, level))..=(level, block(last, level)))
            {
                for r in &bucket.rows {
                    if r.first <= last
                        && first <= r.last
                        && let Some(v) = r.valid.upgrade()
                        && v.load(Ordering::Relaxed)
                    {
                        expired |= v.swap(false, Ordering::AcqRel);
                    }
                }
            }
        }
        expired
    }

    pub(super) fn prune(&mut self) -> bool {
        self.levels = 0;
        let mut live = 0usize;
        self.buckets.retain(|&(level, _), bucket| {
            bucket.compact();
            if bucket.rows.is_empty() {
                return false;
            }
            self.levels |= 1u128 << level;
            live += bucket.rows.len();
            true
        });
        self.collect_at = live;
        self.registrations = 0;
        self.levels != 0
    }
}

impl Drop for Readers {
    fn drop(&mut self) {
        for b in self.buckets.values() {
            for r in &b.rows {
                if let Some(v) = r.valid.upgrade() {
                    v.store(false, Ordering::Release);
                }
            }
        }
    }
}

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
            self.note_source_expired(start, end, reason);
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
