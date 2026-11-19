//! Counts retained work separately from owner-revision-triggered live scans.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static CANDIDATES: AtomicU64 = AtomicU64::new(0);
static LIVE: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static HEAP_HITS: AtomicU64 = AtomicU64::new(0);
static HEAP_SKIPPED: AtomicU64 = AtomicU64::new(0);
static DISJOINT: AtomicU64 = AtomicU64::new(0);
static ALIAS_SKIPPED: AtomicU64 = AtomicU64::new(0);

pub(super) fn resolve(visited: usize, skipped: usize) {
    LIVE.fetch_add(visited as u64, Relaxed);
    SKIPPED.fetch_add(skipped as u64, Relaxed);
    let candidates = CANDIDATES.fetch_add(1, Relaxed) + 1;
    if candidates >= 64 && candidates.is_power_of_two() {
        eprintln!(
            "vk: descriptor recipes candidate_checks={candidates} structural_entries_skipped={} recipe_live_entries_visited={} weak_heap_hits={} heap_key_entries_skipped={} disjoint_target_hits={} alias_entries_skipped={}; owner revision guards incarnation/init; live scans only after resource removal; hazard application and completion ownership retained",
            SKIPPED.load(Relaxed),
            LIVE.load(Relaxed),
            HEAP_HITS.load(Relaxed),
            HEAP_SKIPPED.load(Relaxed),
            DISJOINT.load(Relaxed),
            ALIAS_SKIPPED.load(Relaxed),
        );
    }
}

pub(super) fn disjoint(entries: usize) {
    DISJOINT.fetch_add(1, Relaxed);
    ALIAS_SKIPPED.fetch_add(entries as u64, Relaxed);
}

pub(super) fn heap(entries: usize) {
    HEAP_HITS.fetch_add(1, Relaxed);
    HEAP_SKIPPED.fetch_add(entries as u64, Relaxed);
}
