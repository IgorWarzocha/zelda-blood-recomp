//! Live byte-budget tracking for retained scalar evaluation prefixes.
use super::{CONTINUATION_BYTES, START_BYTES};
use std::{
    fmt,
    sync::atomic::{AtomicUsize, Ordering},
};

pub(super) static LIVE_START_BYTES: AtomicUsize = AtomicUsize::new(0);
pub(super) static LIVE_CONTINUATION_BYTES: AtomicUsize = AtomicUsize::new(0);

pub(crate) fn private_growth(_nodes: usize) {}

pub(crate) fn totals() -> (u64, u64, u64, u64, u64, u64) {
    (
        0,
        0,
        0,
        0,
        (LIVE_START_BYTES.load(Ordering::Relaxed) + LIVE_CONTINUATION_BYTES.load(Ordering::Relaxed))
            as u64,
        0,
    )
}

pub(crate) struct ContinuationTotals(u64, u64);

pub(crate) fn continuation_totals() -> ContinuationTotals {
    ContinuationTotals(
        LIVE_START_BYTES.load(Ordering::Relaxed) as u64,
        LIVE_CONTINUATION_BYTES.load(Ordering::Relaxed) as u64,
    )
}

impl fmt::Display for ContinuationTotals {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(start_live, continuation_live) = self;
        write!(
            out,
            "scalar_start_retained_bytes={start_live} scalar_continuation_retained_bytes={continuation_live} scalar_start_limit_bytes={START_BYTES} scalar_continuation_limit_bytes={CONTINUATION_BYTES}"
        )
    }
}
