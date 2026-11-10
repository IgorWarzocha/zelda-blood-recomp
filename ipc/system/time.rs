//! `nn::time` service replies: ready flag, current time, and snapshot spans.

use std::io::Read;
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
