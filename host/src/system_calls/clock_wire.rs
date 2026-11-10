//! Explicit little-endian clock ABI serialization, with no struct/padding copies.

use ipc::system::{
    CalendarInfo, CalendarTime, ClockSnapshot, SteadyClockTimePoint, SystemClockContext,
};

pub(super) fn calendar(bytes: &[u8]) -> CalendarTime {
    CalendarTime {
        year: i16::from_le_bytes(bytes[..2].try_into().unwrap()),
        month: bytes[2] as i8,
        day: bytes[3] as i8,
        hour: bytes[4] as i8,
        minute: bytes[5] as i8,
        second: bytes[6] as i8,
        pad: bytes[7] as i8,
    }
}
pub(super) fn calendar_bytes(value: CalendarTime) -> [u8; 8] {
    let year = value.year.to_le_bytes();
    [
        year[0],
        year[1],
        value.month as u8,
        value.day as u8,
        value.hour as u8,
        value.minute as u8,
        value.second as u8,
        value.pad as u8,
    ]
}
pub(super) fn info_bytes(value: CalendarInfo) -> [u8; 24] {
    let mut bytes = [0; 24];
    bytes[..4].copy_from_slice(&value.day_of_week.to_le_bytes());
    bytes[4..8].copy_from_slice(&value.day_of_year.to_le_bytes());
    bytes[8..16].copy_from_slice(&value.name);
    bytes[16] = value.dst;
    bytes[20..24].copy_from_slice(&value.utc_offset.to_le_bytes());
    bytes
}
fn info(bytes: &[u8]) -> CalendarInfo {
    CalendarInfo {
        day_of_week: i32::from_le_bytes(bytes[..4].try_into().unwrap()),
        day_of_year: i32::from_le_bytes(bytes[4..8].try_into().unwrap()),
        name: bytes[8..16].try_into().unwrap(),
        dst: bytes[16],
        pad: [0; 3],
        utc_offset: i32::from_le_bytes(bytes[20..24].try_into().unwrap()),
    }
}
fn point(bytes: &[u8]) -> SteadyClockTimePoint {
    SteadyClockTimePoint {
        value: i64_at(bytes),
        source: bytes[8..24].try_into().unwrap(),
    }
}
fn context(bytes: &[u8]) -> SystemClockContext {
    SystemClockContext {
        offset: i64_at(bytes),
        point: point(&bytes[8..]),
    }
}
fn i64_at(bytes: &[u8]) -> i64 {
    i64::from_le_bytes(bytes[..8].try_into().unwrap())
}

pub(super) fn snapshot(bytes: [u8; 0xd0]) -> ClockSnapshot {
    ClockSnapshot {
        user: context(&bytes[..32]),
        network: context(&bytes[32..64]),
        user_time: i64_at(&bytes[64..]),
        network_time: i64_at(&bytes[72..]),
        user_calendar: calendar(&bytes[80..88]),
        network_calendar: calendar(&bytes[88..96]),
        user_info: info(&bytes[96..120]),
        network_info: info(&bytes[120..144]),
        steady: point(&bytes[144..168]),
        location: bytes[168..204].try_into().unwrap(),
        automatic_correction: bytes[204],
        clock_type: bytes[205],
        pad: [0; 2],
    }
}
pub(super) fn snapshot_bytes(value: ClockSnapshot) -> [u8; 0xd0] {
    let mut bytes = [0; 0xd0];
    for (at, ctx) in [(0, value.user), (32, value.network)] {
        bytes[at..at + 8].copy_from_slice(&ctx.offset.to_le_bytes());
        bytes[at + 8..at + 16].copy_from_slice(&ctx.point.value.to_le_bytes());
        bytes[at + 16..at + 32].copy_from_slice(&ctx.point.source);
    }
    bytes[64..72].copy_from_slice(&value.user_time.to_le_bytes());
    bytes[72..80].copy_from_slice(&value.network_time.to_le_bytes());
    bytes[80..88].copy_from_slice(&calendar_bytes(value.user_calendar));
    bytes[88..96].copy_from_slice(&calendar_bytes(value.network_calendar));
    bytes[96..120].copy_from_slice(&info_bytes(value.user_info));
    bytes[120..144].copy_from_slice(&info_bytes(value.network_info));
    bytes[144..152].copy_from_slice(&value.steady.value.to_le_bytes());
    bytes[152..168].copy_from_slice(&value.steady.source);
    bytes[168..204].copy_from_slice(&value.location);
    bytes[204] = value.automatic_correction;
    bytes[205] = value.clock_type;
    bytes
}
