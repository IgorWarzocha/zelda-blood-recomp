//! Small system service overrides (NFP, NIFM, Notify, Prepo, Snapshot).

// --- nfp ---
// `nn::nfp`. The host has no NFC reader.

use crate::{Error, ResultCode};

/// No NFC reader (`NFP_R_DEVICE_NOT_FOUND`).
pub const DEVICE_NOT_FOUND: ResultCode = ResultCode(0x8073);

pub struct Nfp {
    state: u32,
}

impl Nfp {
    pub fn install() -> Self {
        Self { state: 0 }
    }

    pub fn initialize(&mut self) -> ResultCode {
        self.state = 1;
        ResultCode::OK
    }

    pub fn finalize(&mut self) -> ResultCode {
        self.state = 0;
        ResultCode::OK
    }

    pub fn state(&self) -> u64 {
        u64::from(self.state)
    }

    /// Writes a zero count when the pointer is present, then reports no device.
    pub fn list_devices(&self, count: Option<&mut i32>) -> ResultCode {
        if let Some(count) = count {
            *count = 0;
        }
        DEVICE_NOT_FOUND
    }

    pub fn availability_event(&self, event: u64) -> Result<ResultCode, Error> {
        if event == 0 {
            return Err(Error::Fatal(
                "nn::nfp::AttachAvailabilityChangeEvent: null event",
            ));
        }
        Ok(ResultCode::OK)
    }

    pub fn device_state(&self) -> u64 {
        0
    }

    pub fn no_device(&self) -> ResultCode {
        DEVICE_NOT_FOUND
    }
}

// --- nifm ---
// Offline NIFM. No connection and no proxy are provided.


pub const PROXY_BYTES: usize = 0xaa;

pub struct Nifm;

impl Nifm {
    pub fn install() -> Self {
        Self
    }

    pub fn initialize(&self) -> ResultCode {
        ResultCode::OK
    }

    /// Availability, submit, cancel, and error-result queries are all false.
    pub fn offline(&self) -> u64 {
        0
    }

    pub fn proxy_setting(&self, out: Option<&mut [u8; PROXY_BYTES]>) -> Result<ResultCode, Error> {
        let Some(out) = out else {
            return Err(Error::Fatal(
                "nifm: GetCurrentProxySetting requires an output",
            ));
        };
        out.fill(0);
        Ok(ResultCode::OK)
    }
}

// --- notify ---
// `nn::oe` notification queue. A full queue drops the new message.

use std::collections::VecDeque;
use std::sync::Mutex;

use platform::sync::Notifications;

const CAPACITY: usize = 32;

pub struct Notify {
    messages: Mutex<VecDeque<u32>>,
    ready: Notifications,
}

impl Notify {
    pub fn install() -> Self {
        Self {
            messages: Mutex::new(VecDeque::new()),
            ready: Notifications::new(),
        }
    }

    pub fn push(&self, message: u32) {
        let mut queue = self
            .messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if queue.len() < CAPACITY {
            queue.push_back(message);
            drop(queue);
            self.ready.notify();
        }
    }

    pub fn try_pop(&self) -> Option<u32> {
        self.messages
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .pop_front()
    }

    pub fn progress(&self) -> &Notifications {
        &self.ready
    }
}

// --- prepo ---
// Play reports stay local. The `prepo:u` IPC command is the offline failure.


/// `prepo:u` command 10500, `NetworkUnavailable` (module 129, description 105).
pub const NETWORK_UNAVAILABLE: ResultCode = ResultCode(0xD281);

/// `PlayReport::Save` answers success and does not transmit the report.
pub fn save() -> ResultCode {
    ResultCode::OK
}

pub fn immediate_transmission() -> ResultCode {
    ResultCode::OK
}

/// IPC handler from `ipc.c`. Unknown commands stop, as `ipc_unimplemented` does.
pub fn command(command: u32) -> Result<ResultCode, Error> {
    match command {
        10500 => Ok(NETWORK_UNAVAILABLE),
        _ => Err(Error::Fatal("ipc: prepo:u command is not implemented")),
    }
}

// --- snapshot ---
// Clock snapshots and the zone name `ov_system.c` reports.

use super::local_clock::LocalCivil;
use super::time::{ClockSnapshot, SteadyClockTimePoint, SystemClockContext};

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
