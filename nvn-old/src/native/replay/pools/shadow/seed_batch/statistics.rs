//! Bounded normal-path receipts for exact seed reuse and remaining rejection.
use super::super::seed_store::Coverage;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Statistics {
    counts: [u64; 8],
    disjoint_bytes: u64,
    compacted_bytes: u64,
}

impl Statistics {
    pub(super) fn record(&mut self, coverage: Coverage, bytes: usize) {
        self.counts[coverage as usize] += 1;
        if matches!(coverage, Coverage::DisjointWrites) {
            // Requested immutable CPU bytes whose old pool-wide write check
            // would have required another copy; not a GPU bandwidth sample.
            self.disjoint_bytes += bytes as u64;
        }
        if matches!(coverage, Coverage::Compacted) {
            self.compacted_bytes += bytes as u64;
        }
    }

    pub(super) fn report(self, write_metadata: usize) {
        static BATCHES: AtomicU64 = AtomicU64::new(0);
        static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
        static BYTES: AtomicU64 = AtomicU64::new(0);
        static COMPACTED_BYTES: AtomicU64 = AtomicU64::new(0);
        for (counter, count) in COUNTS.iter().zip(self.counts) {
            if count != 0 {
                counter.fetch_add(count, Relaxed);
            }
        }
        if self.disjoint_bytes != 0 {
            BYTES.fetch_add(self.disjoint_bytes, Relaxed);
        }
        if self.compacted_bytes != 0 {
            COMPACTED_BYTES.fetch_add(self.compacted_bytes, Relaxed);
        }
        let batches = BATCHES.fetch_add(1, Relaxed) + 1;
        if batches.is_power_of_two() {
            let counts: [u64; 8] = std::array::from_fn(|index| COUNTS[index].load(Relaxed));
            eprintln!(
                "nvn: queued seed coverage batches={batches} checked_parts={} unchanged={} disjoint_write_reused={} disjoint_request_bytes={} rejected_missing={} rejected_input_generation={} rejected_overlapping_write={} rejected_source={} rejected_offset={} compacted_reused={} compacted_request_bytes={} owner_write_metadata_bytes={write_metadata}; exact original seed/copy lineage and retained comparison pages, no completion inferred",
                counts.iter().sum::<u64>(),
                counts[0],
                counts[1],
                BYTES.load(Relaxed),
                counts[2],
                counts[3],
                counts[4],
                counts[5],
                counts[6],
                counts[7],
                COMPACTED_BYTES.load(Relaxed),
            );
        }
    }
}
