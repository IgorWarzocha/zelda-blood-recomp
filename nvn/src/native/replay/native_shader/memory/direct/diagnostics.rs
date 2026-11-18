//! Bounded activation counts, not timing or executed-memory claims.
use super::Fallback;
use std::sync::atomic::{AtomicU64, Ordering};

pub(in crate::native::replay::native_shader::memory) fn record(
    fallback: Option<Fallback>,
    roots: u64,
    captured: bool,
) {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static DIRECT: AtomicU64 = AtomicU64::new(0);
    static ROOTS: AtomicU64 = AtomicU64::new(0);
    static CAPTURED: AtomicU64 = AtomicU64::new(0);
    static CAPTURED_ROOTS: AtomicU64 = AtomicU64::new(0);
    static FALLBACKS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
    if let Some(reason) = fallback {
        FALLBACKS[reason as usize].fetch_add(1, Ordering::Relaxed);
    } else {
        DIRECT.fetch_add(1, Ordering::Relaxed);
        ROOTS.fetch_add(roots, Ordering::Relaxed);
        if captured {
            CAPTURED.fetch_add(1, Ordering::Relaxed);
            CAPTURED_ROOTS.fetch_add(roots, Ordering::Relaxed);
        }
    }
    let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
    if calls.is_power_of_two() {
        eprintln!(
            "nvn: direct global preparation requests={calls} direct={} direct_roots={} captured_plans={} captured_roots={} fallback_deferred_diagnostic_nested_queuedbank_scalar_unavailable={:?}; captured window and mapping work requires fresh CPU-owned pointers and unchanged dependencies; input admission and faults remain live",
            DIRECT.load(Ordering::Relaxed),
            ROOTS.load(Ordering::Relaxed),
            CAPTURED.load(Ordering::Relaxed),
            CAPTURED_ROOTS.load(Ordering::Relaxed),
            FALLBACKS
                .each_ref()
                .map(|value| value.load(Ordering::Relaxed)),
        );
    }
}
