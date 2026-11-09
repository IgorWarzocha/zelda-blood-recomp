//! Wall clock, process CPU time, and the local zone.

use crate::{Result, os};

/// Wall-clock fields corresponding to `struct tm`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CivilTime {
    pub year: i32,
    /// 1 through 12.
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    /// 0 is Sunday.
    pub weekday: u8,
    /// 0 through 365.
    pub year_day: u16,
    pub is_dst: Option<bool>,
}

const TIME_MAX: i64 = 32_535_215_999;

/// CPU time since the process started, user and kernel. `None` when unknown.
pub fn process_cpu_time() -> Result<Option<u64>> {
    match os::clock_ns(libc::CLOCK_PROCESS_CPUTIME_ID) {
        Ok(0) => Ok(None),
        Ok(ns) => Ok(Some(ns)),
        Err(_) => Ok(None),
    }
}

/// Wall time since the process started. `None` when unknown.
pub fn process_uptime() -> Result<Option<u64>> {
    let text = std::fs::read("/proc/self/stat").unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let Some(paren) = text.rfind(')') else {
        return Ok(None);
    };
    let Some(rest) = text.get(paren + 2..) else {
        return Ok(None);
    };
    let Some(start) = rest
        .split_whitespace()
        .nth(19)
        .and_then(|field| field.parse::<u64>().ok())
    else {
        return Ok(None);
    };
    let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if tick <= 0 {
        return Ok(None);
    }
    let now = os::clock_ns(libc::CLOCK_BOOTTIME).unwrap_or(0);
    let at = start.wrapping_mul(1_000_000_000 / tick as u64);
    Ok(Some(now.saturating_sub(at)))
}

/// Nanoseconds since 1970.
pub fn unix_time_ns() -> Result<u64> {
    os::clock_ns(libc::CLOCK_REALTIME)
}

pub fn local_time_now() -> Result<CivilTime> {
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    civil(now, true)
}

pub fn local_time(unix_s: i64) -> Result<CivilTime> {
    ranged(unix_s, true)
}

pub fn utc_time(unix_s: i64) -> Result<CivilTime> {
    ranged(unix_s, false)
}

/// Standard offset of the local zone, seconds west of UTC.
pub fn timezone_west() -> Result<i64> {
    unsafe {
        tzset();
        Ok(timezone_seconds())
    }
}

unsafe extern "C" {
    fn tzset();
    #[link_name = "timezone"]
    static timezone_seconds_west: libc::c_long;
}

unsafe fn timezone_seconds() -> i64 {
    unsafe { timezone_seconds_west as i64 }
}

fn ranged(unix_s: i64, local: bool) -> Result<CivilTime> {
    if !(0..=TIME_MAX).contains(&unix_s) {
        return Err(crate::Error::Unavailable);
    }
    civil(unix_s as libc::time_t, local)
}

fn civil(instant: libc::time_t, local: bool) -> Result<CivilTime> {
    let mut tm = unsafe { std::mem::zeroed() };
    let got = unsafe {
        if local {
            libc::localtime_r(&instant, &mut tm)
        } else {
            libc::gmtime_r(&instant, &mut tm)
        }
    };
    if got.is_null() {
        return Err(crate::Error::Unavailable);
    }
    Ok(CivilTime {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u8 + 1,
        day: tm.tm_mday as u8,
        hour: tm.tm_hour as u8,
        minute: tm.tm_min as u8,
        second: tm.tm_sec as u8,
        weekday: tm.tm_wday as u8,
        year_day: tm.tm_yday as u16,
        is_dst: match tm.tm_isdst {
            0 => Some(false),
            1.. => Some(true),
            _ => None,
        },
    })
}
