//! Bounded activation counts; no per-root logging or shared hot-path lock.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

static PACKETS: AtomicU64 = AtomicU64::new(0);
static ROOTS: AtomicU64 = AtomicU64::new(0);
static DEFERRED: AtomicU64 = AtomicU64::new(0);
static NO_DEFERRED: AtomicU64 = AtomicU64::new(0);
static NO_REQUESTED_SEED: AtomicU64 = AtomicU64::new(0);
static REQUESTED: AtomicU64 = AtomicU64::new(0);
static RETAINED: AtomicU64 = AtomicU64::new(0);
static UNMATCHED: AtomicU64 = AtomicU64::new(0);

pub(super) fn record(roots: usize, deferred: usize, requested: usize, retained: usize) {
    ROOTS.fetch_add(roots as u64, Relaxed);
    DEFERRED.fetch_add(deferred as u64, Relaxed);
    NO_DEFERRED.fetch_add(u64::from(deferred == 0), Relaxed);
    NO_REQUESTED_SEED.fetch_add(u64::from(requested == 0), Relaxed);
    REQUESTED.fetch_add(requested as u64, Relaxed);
    RETAINED.fetch_add(retained as u64, Relaxed);
    UNMATCHED.fetch_add((requested - retained) as u64, Relaxed);
    let packets = PACKETS.fetch_add(1, Relaxed) + 1;
    if packets >= 256 && packets.is_power_of_two() {
        eprintln!(
            "nvn.pointer_closure packets={packets} roots={} deferred_roots={} no_deferred_packets={} no_requested_seed_packets={} requested_seed_keys={} retained_seed_roots={} unmatched_seed_keys={}",
            ROOTS.load(Relaxed),
            DEFERRED.load(Relaxed),
            NO_DEFERRED.load(Relaxed),
            NO_REQUESTED_SEED.load(Relaxed),
            REQUESTED.load(Relaxed),
            RETAINED.load(Relaxed),
            UNMATCHED.load(Relaxed),
        );
    }
}
