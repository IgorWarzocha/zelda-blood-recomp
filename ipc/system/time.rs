//! `nn::time` service replies: ready flag, current time, and snapshot spans.

use std::io::Read;
use std::sync::Mutex;

use crate::{Error, ResultCode};

pub const TIME_INVALID: ResultCode = ResultCode(0x74);
pub const TIME_SOURCE_MISMATCH: ResultCode = ResultCode(0x18074);

pub struct Time {
    ready: bool,
    source: Mutex<Option<[u8; 16]>>,
}

impl Time {
    pub fn install() -> Self {
        Self {
            ready: false,
            source: Mutex::new(None),
        }
    }

    pub fn initialize(&mut self) -> Result<ResultCode, Error> {
        self.ensure_source()?;
        self.ready = true;
        Ok(ResultCode::OK)
    }

    pub fn finalize(&mut self) -> ResultCode {
        self.ready = false;
        ResultCode::OK
    }

    pub fn is_initialized(&self) -> u64 {
        u64::from(self.ready)
    }

    pub fn source_id(&self) -> Result<[u8; 16], Error> {
        self.ensure_source()
    }

    fn ensure_source(&self) -> Result<[u8; 16], Error> {
        let mut slot = self
            .source
            .lock()
            .map_err(|_| Error::Fatal("time: source lock poisoned"))?;
        if let Some(id) = *slot {
            return Ok(id);
        }
        let mut id = [0u8; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut id))
            .map_err(|_| Error::Fatal("time: source id"))?;
        *slot = Some(id);
        Ok(id)
    }

    pub fn current_time(&self, out: Option<&mut i64>, unix_s: i64) -> ResultCode {
        let Some(out) = out else { return TIME_INVALID };
        *out = unix_s;
        ResultCode::OK
    }

    /// `StandardSteadyClock::now` returns seconds in `x0` only.
    pub fn steady_seconds(monotonic_ms: u64) -> i64 {
        (monotonic_ms / 1000) as i64
    }

    pub fn timespec(out: Option<&mut [i64; 2]>, nanos: u64) -> ResultCode {
        let Some(out) = out else { return TIME_INVALID };
        out[0] = (nanos / 1_000_000_000) as i64;
        out[1] = (nanos % 1_000_000_000) as i64;
        ResultCode::OK
    }

    pub fn to_calendar_utc(posix: Option<i64>) -> u64 {
        let mut calendar = CalendarTime::default();
        utc_calendar(posix.unwrap_or(0), &mut calendar, None);
        pack_calendar(calendar)
    }

    pub fn to_posix_utc(calendar: Option<CalendarTime>) -> Result<i64, Error> {
        let Some(calendar) = calendar else {
            return Err(Error::Fatal(
                "nn::time::ToPosixTimeFromUtc: null calendar time",
            ));
        };
        Ok(posix_from_utc(calendar))
    }

    pub fn span_between(
        out: Option<&mut i64>,
        earlier: Option<&ClockSnapshot>,
        later: Option<&ClockSnapshot>,
    ) -> ResultCode {
        let (Some(out), Some(earlier), Some(later)) = (out, earlier, later) else {
            return TIME_INVALID;
        };
        if earlier.steady.source != later.steady.source {
            return TIME_SOURCE_MISMATCH;
        }
        let Some(span) = later
            .steady
            .value
            .checked_sub(earlier.steady.value)
            .and_then(|seconds| seconds.checked_mul(1_000_000_000))
        else {
            return TIME_INVALID;
        };
        *out = span;
        ResultCode::OK
    }

    /// Different steady sources are zero, not an error. That is the C reply.
    pub fn user_difference(
        earlier: Option<&ClockSnapshot>,
        later: Option<&ClockSnapshot>,
    ) -> Result<i64, Error> {
        let (Some(earlier), Some(later)) = (earlier, later) else {
            return Err(Error::Fatal(
                "nn::time::CalculateStandardUserSystemClockDifferenceByUser: null snapshot",
            ));
        };
        if earlier.user.point.source != later.user.point.source {
            return Ok(0);
        }
        later
            .user
            .offset
            .checked_sub(earlier.user.offset)
            .and_then(|seconds| seconds.checked_mul(1_000_000_000))
            .ok_or(Error::Fatal(
                "time: user clock difference overflows TimeSpan",
            ))
    }
}

// nn::time ABI; ClockSnapshot is the public 0xd0-byte layout.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SteadyClockTimePoint {
    pub value: i64,
    pub source: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemClockContext {
    pub offset: i64,
    pub point: SteadyClockTimePoint,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarTime {
    pub year: i16,
    pub month: i8,
    pub day: i8,
    pub hour: i8,
    pub minute: i8,
    pub second: i8,
    pub pad: i8,
}

impl Default for CalendarTime {
    fn default() -> Self {
        Self {
            year: 0,
            month: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            pad: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarInfo {
    pub day_of_week: i32,
    pub day_of_year: i32,
    pub name: [u8; 8],
    pub dst: u8,
    pub pad: [u8; 3],
    pub utc_offset: i32,
}

impl Default for CalendarInfo {
    fn default() -> Self {
        Self {
            day_of_week: 0,
            day_of_year: 0,
            name: [0; 8],
            dst: 0,
            pad: [0; 3],
            utc_offset: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockSnapshot {
    pub user: SystemClockContext,
    pub network: SystemClockContext,
    pub user_time: i64,
    pub network_time: i64,
    pub user_calendar: CalendarTime,
    pub network_calendar: CalendarTime,
    pub user_info: CalendarInfo,
    pub network_info: CalendarInfo,
    pub steady: SteadyClockTimePoint,
    pub location: [u8; 0x24],
    pub automatic_correction: u8,
    pub clock_type: u8,
    pub pad: [u8; 2],
}

const _: () = {
    assert!(std::mem::size_of::<SteadyClockTimePoint>() == 0x18);
    assert!(std::mem::size_of::<CalendarTime>() == 8);
    assert!(std::mem::size_of::<CalendarInfo>() == 0x18);
    assert!(std::mem::size_of::<ClockSnapshot>() == 0xd0);
};

// Hinnant's civil calendar, the arithmetic in `ov_system.c`.
fn floor_div(a: i64, b: i64) -> i64 {
    a / b - i64::from(a % b != 0 && (a < 0) != (b < 0))
}

pub(super) fn days_from_civil(mut year: i64, month: u32, day: u32) -> i64 {
    if month <= 2 {
        year -= 1;
    }
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u32;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + i64::from(doe) - 719_468
}

fn civil_from_days(day_index: i64) -> (i64, u32, u32) {
    let z = day_index + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = i64::from(yoe) + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn utc_calendar(posix: i64, calendar: &mut CalendarTime, info: Option<&mut CalendarInfo>) -> bool {
    let days = floor_div(posix, 86_400);
    let sec = posix - days * 86_400;
    let (year, month, day) = civil_from_days(days);
    *calendar = CalendarTime {
        year: year as i16,
        month: month as i8,
        day: day as i8,
        hour: (sec / 3600) as i8,
        minute: ((sec / 60) % 60) as i8,
        second: (sec % 60) as i8,
        pad: 0,
    };
    if let Some(info) = info {
        *info = CalendarInfo::default();
        info.day_of_week = (days + 4 - floor_div(days + 4, 7) * 7) as i32;
        info.day_of_year = (days - days_from_civil(year, 1, 1)) as i32;
        info.name[..3].copy_from_slice(b"UTC");
    }
    (-32768..=32767).contains(&year)
}

/// Months outside 1..=12 carry into the year, like `timegm`.
fn posix_from_utc(calendar: CalendarTime) -> i64 {
    let mon = i64::from(calendar.month) - 1;
    let year = i64::from(calendar.year) + floor_div(mon, 12);
    let mon = mon - floor_div(mon, 12) * 12;
    (days_from_civil(year, (mon as u32) + 1, 1) + i64::from(calendar.day) - 1) * 86_400
        + i64::from(calendar.hour) * 3600
        + i64::from(calendar.minute) * 60
        + i64::from(calendar.second)
}

fn pack_calendar(calendar: CalendarTime) -> u64 {
    let bytes = [
        calendar.year as u8,
        (calendar.year >> 8) as u8,
        calendar.month as u8,
        calendar.day as u8,
        calendar.hour as u8,
        calendar.minute as u8,
        calendar.second as u8,
        calendar.pad as u8,
    ];
    u64::from_le_bytes(bytes)
}
