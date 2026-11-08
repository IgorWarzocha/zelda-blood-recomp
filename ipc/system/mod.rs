//! System host overrides from `runtime/ov_system.c`.
//!
//! `nn::oe`, applet, `am`, `prepo`, `nfp`, `aoc`, account, time, `nifm`, and
//! `pl`. `nifm` reports no network. Observers that only call the guest
//! function are not replies and are not implemented here.

mod account;
mod calendar;
mod clock_layout;
mod font;
mod language;
mod local_clock;
mod nfp;
mod nifm;
mod notify;
mod oe;
mod prepo;
mod snapshot;
mod time;

pub use account::{Account, UserHandle, Uid, INVALID as ACCOUNT_INVALID, NICKNAME_BYTES};
pub use clock_layout::{CalendarInfo, CalendarTime, ClockSnapshot, SteadyClockTimePoint, SystemClockContext};
pub use font::{bfttf_size, Fonts, BFTTF_MAGIC, LOAD_STATE_LOADED};
pub use language::{desired_language, pack_code, switch_language};
pub use local_clock::{local_calendar, TIME_MAX};
pub use nfp::{Nfp, DEVICE_NOT_FOUND as NFP_DEVICE_NOT_FOUND};
pub use nifm::{Nifm, PROXY_BYTES};
pub use notify::Notify;
pub use oe::{
    addon_count, applet_resource_user_id, list_addon, previous_program_index, FocusState, Oe,
    OperationMode,
};
pub use prepo::{
    command as prepo_command, immediate_transmission as prepo_transmit, save as prepo_save,
    NETWORK_UNAVAILABLE as PREPO_NETWORK_UNAVAILABLE,
};
pub use snapshot::{from_parts as snapshot_from_parts, location_name};
pub use time::{Time, TIME_INVALID, TIME_SOURCE_MISMATCH};

pub const SOURCES: &[&str] = &["runtime/ov_system.c"];
