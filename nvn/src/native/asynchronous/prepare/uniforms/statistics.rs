//! Bounded demand counts; requested bytes precede overlap merging and capture.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static PACKETS: AtomicU64 = AtomicU64::new(0);
static CANDIDATES: AtomicU64 = AtomicU64::new(0);
static SELECTED: AtomicU64 = AtomicU64::new(0);
static CANDIDATE_BYTES: AtomicU64 = AtomicU64::new(0);
static SELECTED_BYTES: AtomicU64 = AtomicU64::new(0);
static CONSUMERS: AtomicU64 = AtomicU64::new(0);
static GLOBAL_CONSUMERS: AtomicU64 = AtomicU64::new(0);
static CONSERVATIVE_CONSUMERS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Counts {
    pub candidates: u64,
    pub selected: u64,
    pub candidate_bytes: u64,
    pub selected_bytes: u64,
    pub consumers: u64,
    pub global_consumers: u64,
    pub conservative_consumers: u64,
}

impl Counts {
    pub fn record(self) {
        CANDIDATES.fetch_add(self.candidates, Relaxed);
        SELECTED.fetch_add(self.selected, Relaxed);
        CANDIDATE_BYTES.fetch_add(self.candidate_bytes, Relaxed);
        SELECTED_BYTES.fetch_add(self.selected_bytes, Relaxed);
        CONSUMERS.fetch_add(self.consumers, Relaxed);
        GLOBAL_CONSUMERS.fetch_add(self.global_consumers, Relaxed);
        CONSERVATIVE_CONSUMERS.fetch_add(self.conservative_consumers, Relaxed);
        let packets = PACKETS.fetch_add(1, Relaxed) + 1;
        if packets >= 256 && packets.is_power_of_two() {
            eprintln!(
                "nvn.uniform_capture packets={packets} candidate_bindings={} selected_bindings={} candidate_uniform_bytes={} selected_uniform_bytes={} source_consumers={} global_consumers={} conservative_consumers={}",
                CANDIDATES.load(Relaxed),
                SELECTED.load(Relaxed),
                CANDIDATE_BYTES.load(Relaxed),
                SELECTED_BYTES.load(Relaxed),
                CONSUMERS.load(Relaxed),
                GLOBAL_CONSUMERS.load(Relaxed),
                CONSERVATIVE_CONSUMERS.load(Relaxed),
            );
        }
    }
}
