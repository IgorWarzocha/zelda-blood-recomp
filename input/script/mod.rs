//! Timed input script and the recording that writes one.

mod live;
mod parse;
mod play;
mod record;

use crate::map::{Action, action_from_name, action_name};

pub use play::Script;
pub use record::{apply as record, flush_open as flush_record};

/// Game time the script and the recording share.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub frames: u64,
    pub ticks: u64,
    /// `-1` before the world clock starts.
    pub world_us: i64,
}

pub(super) fn action_of(name: &str) -> Option<Action> {
    let action = action_from_name(name)?;
    (!action.is_stick_direction()).then_some(action)
}

pub(super) fn button_name(index: usize) -> &'static str {
    u8::try_from(index)
        .ok()
        .and_then(Action::from_raw)
        .and_then(action_name)
        .unwrap_or("A")
}
