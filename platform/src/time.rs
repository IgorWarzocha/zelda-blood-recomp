//! Monotonic time and sleeps.
//!
//! [`now_ns`] is monotonic, high resolution, and has an arbitrary epoch.
//! [`wait_ns`] uses the high-resolution timer and does not spin: it wakes at
//! most [`crate::WAIT_LATE_NS`] late and never early. [`sleep_ns`] returns no
//! earlier than requested, with overshoot under a millisecond.

use crate::{pending, Result};

/// Fixed `num / den` scale: `t * q + (t * f >> 64)`.
///
/// Monotonic in `t` and at most one below the exact quotient while
/// `t * (num % den) / den` fits in 64 bits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scale {
    pub quotient: u64,
    pub fraction: u64,
}

pub fn now_ns() -> Result<u64> {
    pending()
}

pub fn now_ms() -> Result<u64> {
    Ok(now_ns()? / 1_000_000)
}

/// Raw monotonic counter. On Linux this is nanoseconds, so [`counter_hz`] is 1e9.
pub fn counter() -> Result<u64> {
    pending()
}

pub fn counter_hz() -> Result<u64> {
    pending()
}

/// Asks for timed waits accurate to 1 ms or better. Call before threads.
pub fn request_timer_1ms() -> Result<()> {
    pending()
}

pub fn scale(_numerator: u64, _denominator: u64) -> Result<Scale> {
    pending()
}

pub fn scaled(_scale: Scale, _ticks: u64) -> Result<u64> {
    pending()
}

pub fn sleep_ns(_ns: u64) -> Result<()> {
    pending()
}

pub fn wait_ns(_ns: u64) -> Result<()> {
    pending()
}

/// Coarse sleep at the scheduler's granularity, without spinning.
pub fn sleep_ms(_ms: u32) -> Result<()> {
    pending()
}
