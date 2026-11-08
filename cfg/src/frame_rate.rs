//! Frame limit and real-time frame step.
//!
//! `fps60`, `realtime`, and `cloth` are patch sets. `cloth` needs `realtime`.
//! The step is the moving average of the last [`FrameStep::SAMPLE_COUNT`]
//! display intervals, and no sample is longer than [`FrameStep::MAX_STEP_SECONDS`].
//! A gap of [`FrameStep::RESET_GAP_SECONDS`] restarts the average.
//!
//! A game version of 0, which this Zelda build uses, starts the world clock at
//! the first present. A non-zero version waits until [`FrameStep::observe_player`]
//! reports the player off the origin. `Display` uses [`FrameStep::set_monitor_hz`];
//! an unknown rate counts as 60 in [`FrameStep::cap_ns`].

use std::sync::Arc;

use crate::error::Result;
use crate::patches::PatchTable;
use crate::settings::Settings;
use crate::state::Inner;
use crate::{frame_clock, frame_limit};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameLimit {
    Unread,
    Display,
    Hz(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorldClock {
    BeforeLoad,
    Running(i64),
}

pub struct FrameStep {
    pub(crate) settings: Arc<Inner>,
    pub(crate) patches: crate::patches::PatchShared,
    pub(crate) realtime: bool,
    pub(crate) step_now: f64,
    pub(crate) last_ns: u64,
    pub(crate) samples: [f64; 5],
    pub(crate) sample_count: usize,
    pub(crate) sample_next: usize,
    pub(crate) limit: FrameLimit,
    pub(crate) limit_seen: u32,
    pub(crate) limit_read: bool,
    pub(crate) fps60: Option<crate::patches::PatchId>,
    pub(crate) fps60_ready: bool,
    pub(crate) monitor_hz: Option<f64>,
    pub(crate) game_version: i32,
    pub(crate) player: Option<[f32; 3]>,
    pub(crate) world_us: i64,
    pub(crate) game_us: u64,
}

impl FrameStep {
    pub const SAMPLE_COUNT: usize = 5;
    pub const MAX_STEP_SECONDS: f64 = 1.0 / 15.0;
    pub const RESET_GAP_SECONDS: f64 = 0.25;
    pub const FIRST_STEP_SECONDS: f64 = 1.0 / 60.0;
    pub const MIN_LIMIT_HZ: u32 = 30;
    pub const MAX_LIMIT_HZ: u32 = 360;

    pub fn init(settings: &Settings, patches: &mut PatchTable) -> Result<Self> {
        Self::with_game_version(settings, patches, 0)
    }

    pub fn with_game_version(
        settings: &Settings,
        patches: &mut PatchTable,
        game_version: i32,
    ) -> Result<Self> {
        let mut step = Self::blank(settings, patches, game_version);
        let Some(realtime) = step.patches.id("realtime") else {
            return Ok(step);
        };
        if !step.patches.enabled(realtime) {
            if let Some(cloth) = step.patches.id("cloth") {
                if step.patches.enabled(cloth) {
                    step.patches.switch(cloth, false);
                }
            }
        }
        if step.patches.enabled(realtime) {
            frame_clock::store_step(&mut step, Self::FIRST_STEP_SECONDS);
            step.realtime = true;
        }
        frame_limit::refresh(&mut step);
        Ok(step)
    }

    pub fn realtime(&self) -> Result<bool> {
        Ok(self.realtime)
    }

    fn blank(settings: &Settings, patches: &PatchTable, game_version: i32) -> Self {
        Self {
            settings: Arc::clone(&settings.inner),
            patches: patches.shared(),
            realtime: false,
            step_now: Self::FIRST_STEP_SECONDS,
            last_ns: 0,
            samples: [0.0; 5],
            sample_count: 0,
            sample_next: 0,
            limit: FrameLimit::Unread,
            limit_seen: 0,
            limit_read: false,
            fps60: None,
            fps60_ready: false,
            monitor_hz: None,
            game_version,
            player: None,
            world_us: -1,
            game_us: 0,
        }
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
    }
}
