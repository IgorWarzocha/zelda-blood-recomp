//! Host local calendar, bounded to the C runtime's 1970..3000 window.

use super::calendar::days_from_civil;
use super::clock_layout::{CalendarInfo, CalendarTime};

/// Windows CRT localtime range used by both hosts (`PLAT_TIME_MAX`).
pub const TIME_MAX: i64 = 32_535_215_999;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalCivil {
    pub calendar: CalendarTime,
    pub info: CalendarInfo,
}

/// `None` outside the accepted range or when `localtime_r` fails.
pub fn local_calendar(posix: i64) -> Option<LocalCivil> {
    if !(0..=TIME_MAX).contains(&posix) {
        return None;
    }
    let tm = local_tm(posix)?;
    let year = i64::from(tm.year) + 1900;
    let month = tm.month as u32 + 1;
    let as_utc = days_from_civil(year, month, tm.day as u32) * 86_400
        + i64::from(tm.hour) * 3600
        + i64::from(tm.minute) * 60
        + i64::from(tm.second);
    let offset = (as_utc - posix) as i32;
    let calendar = CalendarTime {
        year: year as i16,
        month: month as i8,
        day: tm.day,
        hour: tm.hour,
        minute: tm.minute,
        second: tm.second,
        pad: 0,
    };
    let mut info = CalendarInfo::default();
    info.day_of_week = tm.wday;
    info.day_of_year = tm.yday;
    write_zone_name(&mut info.name, offset);
    info.dst = u8::from(tm.isdst > 0);
    info.utc_offset = offset;
    Some(LocalCivil { calendar, info })
}

fn write_zone_name(name: &mut [u8; 8], offset: i32) {
    let absolute = offset.unsigned_abs();
    let text = if offset == 0 {
        "UTC".to_string()
    } else if absolute % 3600 != 0 {
        format!("{}{:02}{:02}", sign(offset), absolute / 3600, absolute / 60 % 60)
    } else {
        format!("{}{:02}", sign(offset), absolute / 3600)
    };
    let bytes = text.as_bytes();
    name[..bytes.len().min(8)].copy_from_slice(&bytes[..bytes.len().min(8)]);
}

fn sign(offset: i32) -> char {
    if offset < 0 { '-' } else { '+' }
}

struct CivilTm {
    second: i8,
    minute: i8,
    hour: i8,
    day: i8,
    month: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
}

fn local_tm(posix: i64) -> Option<CivilTm> {
    let mut tm = LibcTm::default();
    let ok = unsafe { localtime_r(&posix, &mut tm) };
    if ok.is_null() {
        return None;
    }
    Some(CivilTm {
        second: tm.tm_sec as i8,
        minute: tm.tm_min as i8,
        hour: tm.tm_hour as i8,
        day: tm.tm_mday as i8,
        month: tm.tm_mon,
        year: tm.tm_year,
        wday: tm.tm_wday,
        yday: tm.tm_yday,
        isdst: tm.tm_isdst,
    })
}

#[repr(C)]
struct LibcTm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: i64,
    tm_zone: *const i8,
}

impl Default for LibcTm {
    fn default() -> Self {
        Self {
            tm_sec: 0, tm_min: 0, tm_hour: 0, tm_mday: 0, tm_mon: 0, tm_year: 0,
            tm_wday: 0, tm_yday: 0, tm_isdst: 0, tm_gmtoff: 0, tm_zone: std::ptr::null(),
        }
    }
}

extern "C" {
    /// Glibc `struct tm` on this host. The call is sound: `tm` is a valid out pointer
    /// and `posix` is in the range `localtime_r` accepts.
    fn localtime_r(timep: *const i64, result: *mut LibcTm) -> *mut LibcTm;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_times_outside_the_crt_window() {
        assert!(local_calendar(-1).is_none());
        assert!(local_calendar(TIME_MAX + 1).is_none());
    }
}
