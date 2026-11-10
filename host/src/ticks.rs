//! Guest virtual counter (`CNTVCT_EL0` and `CNTPCT_EL0`).
//!
//! This game's Switch 2 counter runs at 31.25 MHz. The value is time since the first read,
//! scaled to that rate.

use std::sync::OnceLock;
use std::time::Instant;

/// `runtime/main.c::rt_tick_hz` for oot-update (`rt_game_version == 0`).
pub(crate) const HZ: u64 = 31_250_000;

pub(crate) fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    let start = START.get_or_init(Instant::now);
    let ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    (u128::from(ns) * u128::from(HZ) / 1_000_000_000) as u64
}
