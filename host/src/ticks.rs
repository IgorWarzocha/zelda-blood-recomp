//! Guest virtual counter (`CNTVCT_EL0` and `CNTPCT_EL0`).
//!
//! The counter runs at 19.2 MHz. The value is time since the first read,
//! scaled to that rate.

use std::sync::OnceLock;
use std::time::Instant;

/// `CNTFRQ_EL0` on the Switch.
pub(crate) const HZ: u64 = 19_200_000;

pub(crate) fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    ns.saturating_mul(HZ) / 1_000_000_000
}
