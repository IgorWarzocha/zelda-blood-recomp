//! Invocation-local storage binding membership, never source or ownership authority.
use crate::native::replay::Range;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(in crate::native::asynchronous::prepare) struct Selection {
    pending: [u16; 8],
    candidates: u64,
    appended: u64,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            pending: [u16::MAX; 8],
            candidates: 0,
            appended: 0,
        }
    }
}

impl Selection {
    pub(in crate::native::asynchronous::prepare) fn bind(&mut self, stage: usize, slot: usize) {
        self.pending[stage] |= 1 << slot;
    }

    pub(in crate::native::asynchronous::prepare) fn select(
        &mut self,
        stage: usize,
        count: usize,
        bindings: &[Range; 16],
        ranges: &mut Vec<Range>,
    ) {
        // The caller still validates each consumer's program/source and count.
        // One binding version contributes the same range at every consumer;
        // the final exact-range union previously removed all these duplicates.
        let mut mask = ((1u32 << count) - 1) as u16 & self.pending[stage];
        self.pending[stage] &= !mask;
        self.candidates += count as u64;
        self.appended += u64::from(mask.count_ones());
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            ranges.push(bindings[slot]);
            mask &= mask - 1;
        }
    }

    pub(in crate::native::asynchronous::prepare) fn record(self) {
        static PACKETS: AtomicU64 = AtomicU64::new(0);
        static CANDIDATES: AtomicU64 = AtomicU64::new(0);
        static APPENDED: AtomicU64 = AtomicU64::new(0);
        CANDIDATES.fetch_add(self.candidates, Relaxed);
        APPENDED.fetch_add(self.appended, Relaxed);
        let packets = PACKETS.fetch_add(1, Relaxed) + 1;
        if packets >= 256 && packets.is_power_of_two() {
            let candidates = CANDIDATES.load(Relaxed);
            let appended = APPENDED.load(Relaxed);
            eprintln!(
                "nvn.storage_capture packets={packets} candidate_entries={candidates} appended_entries={appended} duplicate_entries_avoided={}; invocation-local binding versions, fresh consumer validation and final exact-range union retained",
                candidates.saturating_sub(appended),
            );
        }
    }
}
