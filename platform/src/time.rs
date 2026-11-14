//! Monotonic time and sleeps.
//!
//! [`now_ns`] is `CLOCK_MONOTONIC`. [`wait_ns`] is `nanosleep` and does not
//! spin: it wakes at most [`crate::WAIT_LATE_NS`] late and never early.
//! [`sleep_ns`] sleeps until 100 µs before the deadline, then yields until
//! the deadline, matching `plat_sleep_ns`.

use crate::{Result, os};

/// How long [`sleep_ns`] spends yielding at the end of a longer sleep.
const SPIN_NS: u64 = 100_000;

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
    os::clock_ns(libc::CLOCK_MONOTONIC)
}

pub fn now_ms() -> Result<u64> {
    Ok(now_ns()? / 1_000_000)
}

/// Raw monotonic counter. On Linux this is nanoseconds, so [`counter_hz`] is 1e9.
pub fn counter() -> Result<u64> {
    now_ns()
}

pub fn counter_hz() -> Result<u64> {
    Ok(1_000_000_000)
}

/// Disable timer coalescing slack for this thread and its future children.
/// Set before spawning guest/replay workers. This does not promise 1 ns wake
/// latency: OS scheduling can still delay an expired timer.
pub fn precise_timers() -> Result<()> {
    os::posix(unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1u64, 0u64, 0u64, 0u64) })
}

pub fn scale(numerator: u64, denominator: u64) -> Result<Scale> {
    if denominator == 0 {
        return Err(crate::Error::Unavailable);
    }
    let remainder = numerator % denominator;
    let fraction = (((remainder as u128) << 64) / denominator as u128) as u64;
    Ok(Scale {
        quotient: numerator / denominator,
        fraction,
    })
}

pub fn scaled(scale: Scale, ticks: u64) -> Result<u64> {
    let high = ((ticks as u128).wrapping_mul(scale.fraction as u128) >> 64) as u64;
    Ok(ticks.wrapping_mul(scale.quotient).wrapping_add(high))
}

pub fn sleep_ns(ns: u64) -> Result<()> {
    let end = now_ns()?.wrapping_add(ns);
    if ns > SPIN_NS {
        let at = end - SPIN_NS;
        let when = os::timespec_from_ns(at);
        while unsafe {
            libc::clock_nanosleep(
                libc::CLOCK_MONOTONIC,
                libc::TIMER_ABSTIME,
                &when,
                std::ptr::null_mut(),
            )
        } == libc::EINTR
        {}
    }
    while now_ns()? < end {
        unsafe { libc::sched_yield() };
    }
    Ok(())
}

pub fn wait_ns(ns: u64) -> Result<()> {
    let mut remain = os::timespec_from_ns(ns);
    while unsafe { libc::nanosleep(&remain, &mut remain) } == -1 && os::errno() == libc::EINTR {}
    Ok(())
}

/// Coarse sleep at the scheduler's granularity, without spinning.
pub fn sleep_ms(ms: u32) -> Result<()> {
    let mut remain = libc::timespec {
        tv_sec: (ms / 1000) as libc::time_t,
        tv_nsec: (ms % 1000) as libc::c_long * 1_000_000,
    };
    while unsafe { libc::nanosleep(&remain, &mut remain) } == -1 && os::errno() == libc::EINTR {}
    Ok(())
}
