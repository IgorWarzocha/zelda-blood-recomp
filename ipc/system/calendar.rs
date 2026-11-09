//! Hinnant's civil calendar, the arithmetic in `ov_system.c`.

use super::clock_layout::{CalendarInfo, CalendarTime};

pub fn floor_div(a: i64, b: i64) -> i64 {
    a / b - i64::from(a % b != 0 && (a < 0) != (b < 0))
}

pub fn days_from_civil(mut year: i64, month: u32, day: u32) -> i64 {
    if month <= 2 {
        year -= 1;
    }
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = (year - era * 400) as u32;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + i64::from(doe) - 719_468
}

pub fn civil_from_days(day_index: i64) -> (i64, u32, u32) {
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

pub fn utc_calendar(
    posix: i64,
    calendar: &mut CalendarTime,
    info: Option<&mut CalendarInfo>,
) -> bool {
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
pub fn posix_from_utc(calendar: CalendarTime) -> i64 {
    let mon = i64::from(calendar.month) - 1;
    let year = i64::from(calendar.year) + floor_div(mon, 12);
    let mon = mon - floor_div(mon, 12) * 12;
    (days_from_civil(year, (mon as u32) + 1, 1) + i64::from(calendar.day) - 1) * 86_400
        + i64::from(calendar.hour) * 3600
        + i64::from(calendar.minute) * 60
        + i64::from(calendar.second)
}

pub fn pack_calendar(calendar: CalendarTime) -> u64 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_epoch_and_month_carry() {
        let mut calendar = CalendarTime::default();
        let mut info = CalendarInfo::default();
        assert!(utc_calendar(0, &mut calendar, Some(&mut info)));
        assert_eq!((calendar.year, calendar.month, calendar.day), (1970, 1, 1));
        assert_eq!((info.day_of_week, info.day_of_year), (4, 0));
        assert_eq!(posix_from_utc(calendar), 0);
        let carried = CalendarTime {
            year: 1970,
            month: 13,
            day: 1,
            ..CalendarTime::default()
        };
        let january = CalendarTime {
            year: 1971,
            month: 1,
            day: 1,
            ..CalendarTime::default()
        };
        assert_eq!(posix_from_utc(carried), posix_from_utc(january));
    }
}
