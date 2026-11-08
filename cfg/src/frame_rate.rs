//! Frame limit and real-time frame step.
//!
//! The C file adapts the MacNativeGames frame step (MIT). `fps60`, `realtime`,
//! and `cloth` are patch sets. `cloth` needs `realtime`. The step is the moving
//! average of the last [`FrameStep::SAMPLE_COUNT`] display intervals, and no
//! sample is longer than [`FrameStep::MAX_STEP_SECONDS`]. A gap of
//! [`FrameStep::RESET_GAP_SECONDS`] restarts the average. There is no lower bound.
//!
//! Each present publishes one 64-bit word (ratio, then seconds) and one 32-bit
//! interval. The guest may observe either store on its own. Both stay finite.
//! The world clock starts at the first present that finds the player off the
//! origin, which is the end of the first save load. Recorded input is timed from
//! that clock. Game ticks count from the first present, including the title.

use crate::patches::PatchTable;
use crate::settings::Settings;
use crate::{pending, Result};

/// Limit read from `TOTK_FPS_LIMIT`.
///
/// Whole rates from [`FrameStep::MIN_LIMIT_HZ`] to [`FrameStep::MAX_LIMIT_HZ`]
/// are accepted. Unset, `TOTK_FPS60=0` still means 30 and anything else means 60.
/// A limit of 30 switches `fps60` off. Every other limit switches it on. Above 60,
/// or `Display`, the pacer stays at 60 unless the real-time step is on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameLimit {
    /// Not read yet.
    Unread,
    /// `TOTK_FPS_LIMIT=display`, the window monitor's refresh rate.
    Display,
    Hz(u32),
}

/// Microseconds of world time (`frame_step_world_us`).
///
/// The C sentinel before the clock starts is `-1`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorldClock {
    BeforeLoad,
    /// Microseconds since the present that started the clock. Zero is that present.
    Running(i64),
}

/// Pacer limit and the step written to the patch page.
#[derive(Debug)]
pub struct FrameStep {
    _private: (),
}

impl FrameStep {
    pub const SAMPLE_COUNT: usize = 5;
    /// Longest step. A longer frame slows the game down.
    pub const MAX_STEP_SECONDS: f64 = 1.0 / 15.0;
    /// A gap this long (a load, a debugger) restarts the average.
    pub const RESET_GAP_SECONDS: f64 = 0.25;
    pub const FIRST_STEP_SECONDS: f64 = 1.0 / 60.0;
    pub const MIN_LIMIT_HZ: u32 = 30;
    pub const MAX_LIMIT_HZ: u32 = 360;

    /// Reads the three sets and writes the first step when `realtime` is on (`frame_step_init`).
    ///
    /// With no `realtime` set, the game keeps shipping 30 fps whole-vsync steps.
    pub fn init(_settings: &Settings, _patches: &mut PatchTable) -> Result<Self> {
        pending()
    }

    /// The real-time step owns the patch-page words (`frame_step_realtime`).
    pub fn realtime(&self) -> Result<bool> {
        let _ = self;
        pending()
    }

    /// Nanoseconds the pacer may hold a frame (`frame_step_cap_ns`).
    ///
    /// Refreshes the limit from settings when [`Settings::version`] changed.
    /// An unknown display rate counts as 60. The result is clamped to
    /// [`Self::MIN_LIMIT_HZ`] and [`Self::MAX_LIMIT_HZ`].
    pub fn cap_ns(&mut self) -> Result<u64> {
        let _ = self;
        pending()
    }

    /// Rate the limit gives the performance overlay (`frame_step_limit_hz`).
    ///
    /// Zero before the first read. `Display` uses the monitor rate. Without the
    /// real-time step the overlay stops at 60.
    pub fn limit_hz(&self) -> Result<f64> {
        let _ = self;
        pending()
    }

    /// World clock (`frame_step_world_us`).
    pub fn world_clock(&self) -> Result<WorldClock> {
        let _ = self;
        pending()
    }

    /// 60 Hz ticks of game time since the first present (`frame_step_ticks`).
    pub fn ticks(&self) -> Result<u64> {
        let _ = self;
        pending()
    }

    /// One presented frame (`frame_step_present`).
    ///
    /// `display_ns` is the display time the pacer gives that present, waits
    /// included. `interval` is the game's present interval: 1, 2, or 3 or more.
    pub fn on_present(&mut self, _display_ns: u64, _interval: i32) -> Result<()> {
        let _ = self;
        pending()
    }
}

#[cfg(test)]
mod tests {
    use super::FrameStep;

    #[test]
    fn step_bounds_are_ordered() {
        assert!(FrameStep::FIRST_STEP_SECONDS < FrameStep::MAX_STEP_SECONDS);
        assert!(FrameStep::MAX_STEP_SECONDS < FrameStep::RESET_GAP_SECONDS);
        assert!(FrameStep::MIN_LIMIT_HZ < 60 && 60 < FrameStep::MAX_LIMIT_HZ);
        assert_eq!(FrameStep::SAMPLE_COUNT, 5);
    }
}
