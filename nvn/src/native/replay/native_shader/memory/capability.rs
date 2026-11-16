//! A compiler-proven absent consumer needs no queued global-root preparation.
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn unused(access: u32) -> bool {
    static REQUESTS: AtomicU64 = AtomicU64::new(0);
    static UNUSED: AtomicU64 = AtomicU64::new(0);
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    let unused = access == 0;
    let skipped = if unused {
        UNUSED.fetch_add(1, Ordering::Relaxed) + 1
    } else {
        UNUSED.load(Ordering::Relaxed)
    };
    if requests.is_power_of_two() {
        eprintln!(
            "nvn: native global preparation requests={requests} no_consumers={skipped}; compiler-proven absent global access skips root selection, scalar proofs and binding plans; constants, typed images and fault roots remain live"
        );
    }
    unused
}
