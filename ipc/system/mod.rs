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

pub use account::{Account, INVALID as ACCOUNT_INVALID, NICKNAME_BYTES, Uid, UserHandle};
pub use clock_layout::{
    CalendarInfo, CalendarTime, ClockSnapshot, SteadyClockTimePoint, SystemClockContext,
};
pub use font::{BFTTF_MAGIC, Fonts, LOAD_STATE_LOADED, bfttf_size};
pub use language::{desired_language, pack_code, switch_language};
pub use local_clock::{TIME_MAX, local_calendar};
pub use nfp::{DEVICE_NOT_FOUND as NFP_DEVICE_NOT_FOUND, Nfp};
pub use nifm::{Nifm, PROXY_BYTES};
pub use notify::Notify;
pub use oe::{
    FocusState, Oe, OperationMode, addon_count, applet_resource_user_id, list_addon,
    previous_program_index,
};
pub use prepo::{
    NETWORK_UNAVAILABLE as PREPO_NETWORK_UNAVAILABLE, command as prepo_command,
    immediate_transmission as prepo_transmit, save as prepo_save,
};
pub use snapshot::{from_parts as snapshot_from_parts, location_name};
pub use time::{TIME_INVALID, TIME_SOURCE_MISMATCH, Time};

pub const SOURCES: &[&str] = &["runtime/ov_system.c"];
