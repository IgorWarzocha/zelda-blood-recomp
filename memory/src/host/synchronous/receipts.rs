//! Weak, page-rounded receipt subscribers owned by the broker's history lock.
use super::{Synchronous, merge};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

struct Reader {
    start: u64,
    end: u64,
    prefix_end: u64,
    valid: Weak<AtomicBool>,
}

#[derive(Default)]
pub(super) struct Readers(Vec<Reader>);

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
        let readers = &mut self.source_readers.0;
        readers.retain(|reader| {
            reader
                .valid
                .upgrade()
                .is_some_and(|v| v.load(Ordering::Acquire))
        });
        let valid = Arc::downgrade(valid);
        readers.extend(ranges.into_iter().map(|(start, end)| Reader {
            start,
            end,
            prefix_end: 0,
            valid: valid.clone(),
        }));
        readers.sort_unstable_by_key(|reader| reader.start);
        let mut end = 0;
        for reader in readers {
            end = end.max(reader.end);
            reader.prefix_end = end;
        }
    }

    pub(in crate::host) fn invalidate_source_receipts(&self, start: u64, end: u64) -> bool {
        let readers = &self.source_readers.0;
        let next = readers.partition_point(|reader| reader.start < end);
        let mut expired = false;
        for reader in readers[..next]
            .iter()
            .rev()
            .take_while(|reader| reader.prefix_end > start)
        {
            if reader.end > start
                && let Some(valid) = reader.valid.upgrade()
                && valid.load(Ordering::Relaxed)
            {
                expired |= valid.swap(false, Ordering::AcqRel);
            }
        }
        expired
    }

    pub(super) fn expire_first_write(&self, start: u64, end: u64) {
        if self.invalidate_source_receipts(start, end) {
            static EXPIRED: AtomicU64 = AtomicU64::new(0);
            let count = EXPIRED.fetch_add(1, Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!("memory: synchronous CPU first-write source receipt expirations={count}");
            }
        }
    }

    pub(in crate::host) fn clear_source_receipts(&mut self) {
        for reader in self.source_readers.0.drain(..) {
            if let Some(valid) = reader.valid.upgrade() {
                valid.store(false, Ordering::Release);
            }
        }
    }
}
