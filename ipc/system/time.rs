//! `nn::time` service replies: ready flag, current time, and snapshot spans.

use std::sync::Mutex;

use super::calendar::{pack_calendar, posix_from_utc, utc_calendar};
use super::clock_layout::{CalendarTime, ClockSnapshot};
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

    pub fn initialize(&mut self) -> ResultCode {
        self.ensure_source();
        self.ready = true;
        ResultCode::OK
    }

    pub fn finalize(&mut self) -> ResultCode {
        self.ready = false;
        ResultCode::OK
    }

    pub fn is_initialized(&self) -> u64 {
        u64::from(self.ready)
    }

    pub fn source_id(&self) -> [u8; 16] {
        self.ensure_source()
    }

    fn ensure_source(&self) -> [u8; 16] {
        let mut slot = self
            .source
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(id) = *slot {
            return id;
        }
        let mut id = [0u8; 16];
        if let Ok(bytes) = std::fs::read("/dev/urandom") {
            let n = bytes.len().min(16);
            id[..n].copy_from_slice(&bytes[..n]);
        }
        if id == [0; 16] {
            id[0] = 1;
        }
        *slot = Some(id);
        id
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
        *out = (later.steady.value - earlier.steady.value) * 1_000_000_000;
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
        Ok((later.user.offset - earlier.user.offset) * 1_000_000_000)
    }
}

#[cfg(test)]
mod tests {
    use super::super::clock_layout::{CalendarInfo, CalendarTime};
    use super::super::local_clock::LocalCivil;
    use super::super::snapshot::from_parts;
    use super::*;
    use crate::ResultCode;

    #[test]
    fn span_follows_the_source_id() {
        let local = LocalCivil {
            calendar: CalendarTime::default(),
            info: CalendarInfo::default(),
        };
        let earlier = from_parts(100, 40, [7; 16], 18_000, local);
        let later = from_parts(130, 50, [7; 16], 0, local);
        let mismatched = from_parts(130, 50, [8; 16], 0, local);
        let mut span = 0;
        assert_eq!(
            Time::span_between(Some(&mut span), Some(&earlier), Some(&later)),
            ResultCode::OK
        );
        assert_eq!(span, 10 * 1_000_000_000);
        assert_eq!(
            Time::span_between(None, Some(&earlier), Some(&later)),
            TIME_INVALID
        );
        assert_eq!(
            Time::span_between(Some(&mut span), Some(&earlier), Some(&mismatched)),
            TIME_SOURCE_MISMATCH
        );
        assert_eq!(
            Time::user_difference(Some(&earlier), Some(&mismatched)).unwrap(),
            0
        );
    }

    #[test]
    fn null_outputs_are_invalid() {
        assert_eq!(Time::install().current_time(None, 1), TIME_INVALID);
        assert_eq!(Time::timespec(None, 1), TIME_INVALID);
        let mut out = [0; 2];
        assert_eq!(
            Time::timespec(Some(&mut out), 1_500_000_000),
            ResultCode::OK
        );
        assert_eq!(out, [1, 500_000_000]);
        assert!(Time::to_posix_utc(None).is_err());
    }
}
