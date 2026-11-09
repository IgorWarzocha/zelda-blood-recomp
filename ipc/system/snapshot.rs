//! Clock snapshots and the zone name `ov_system.c` reports.

use super::clock_layout::{ClockSnapshot, SteadyClockTimePoint, SystemClockContext};
use super::local_clock::LocalCivil;

pub fn location_name(west_seconds: i64) -> [u8; 0x24] {
    let mut out = [0u8; 0x24];
    let text = if west_seconds == 0 || west_seconds % 3600 != 0 {
        "UTC".to_string()
    } else {
        format!("Etc/GMT{:+}", west_seconds / 3600)
    };
    let bytes = text.as_bytes();
    let n = bytes.len().min(out.len() - 1);
    out[..n].copy_from_slice(&bytes[..n]);
    out
}

pub fn from_parts(
    unix_s: i64,
    steady_s: i64,
    source: [u8; 16],
    west_seconds: i64,
    local: LocalCivil,
) -> ClockSnapshot {
    let steady = SteadyClockTimePoint {
        value: steady_s,
        source,
    };
    let context = SystemClockContext {
        offset: unix_s - steady_s,
        point: steady,
    };
    ClockSnapshot {
        user: context,
        network: context,
        user_time: unix_s,
        network_time: unix_s,
        user_calendar: local.calendar,
        network_calendar: local.calendar,
        user_info: local.info,
        network_info: local.info,
        steady,
        location: location_name(west_seconds),
        automatic_correction: 1,
        clock_type: 0,
        pad: [0; 2],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_name_uses_posix_sign() {
        assert_eq!(&location_name(0)[..3], b"UTC");
        assert_eq!(&location_name(1800)[..3], b"UTC");
        assert_eq!(&location_name(18_000)[..10], b"Etc/GMT+5\0");
    }
}
