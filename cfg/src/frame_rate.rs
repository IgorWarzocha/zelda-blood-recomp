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
use crate::lookup::get_name;
use crate::patches::{PatchId, PatchTable};
use crate::settings::{Inner, Settings};
use crate::text::parse_i32_full;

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
    settings: Arc<Inner>,
    patches: crate::patches::PatchShared,
    realtime: bool,
    step_now: f64,
    last_ns: u64,
    samples: [f64; 5],
    sample_count: usize,
    sample_next: usize,
    limit: FrameLimit,
    limit_seen: u32,
    limit_read: bool,
    fps60: Option<crate::patches::PatchId>,
    fps60_ready: bool,
    monitor_hz: Option<f64>,
    game_version: i32,
    player: Option<[f32; 3]>,
    world_us: i64,
    game_us: u64,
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
            store_step(&mut step, Self::FIRST_STEP_SECONDS);
            step.realtime = true;
        }
        refresh(&mut step);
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

// Store an f32 game step but keep the original f64 average for the world clock.
fn store_step(step: &mut FrameStep, seconds: f64) {
    let seconds = seconds as f32;
    step.step_now = f64::from(seconds);
}

impl FrameStep {
    pub fn observe_player(&mut self, pos: Option<[f32; 3]>) {
        self.player = pos;
    }

    pub fn world_clock(&self) -> Result<WorldClock> {
        if self.world_us < 0 {
            Ok(WorldClock::BeforeLoad)
        } else {
            Ok(WorldClock::Running(self.world_us))
        }
    }

    pub fn ticks(&self) -> Result<u64> {
        Ok(self.game_us * 60 / 1_000_000)
    }

    pub fn on_present(&mut self, display_ns: u64, interval: i32) -> Result<()> {
        refresh(self);
        let dt = if self.last_ns == 0 {
            0.0
        } else {
            display_ns.wrapping_sub(self.last_ns) as f64 * 1e-9
        };
        let mut step = 0.0;
        if self.realtime && self.last_ns != 0 {
            step = self.sample(dt);
        }
        self.last_ns = display_ns;
        let game = if self.realtime {
            self.step_now
        } else {
            f64::from(if interval > 0 { interval } else { 1 }) / 60.0
        };
        self.game_us += (game * 1e6 + 0.5) as u64;
        self.advance_world(dt, step);
        Ok(())
    }

    fn sample(&mut self, dt: f64) -> f64 {
        if dt > Self::RESET_GAP_SECONDS || dt < 0.001 {
            self.sample_count = 0;
            self.sample_next = 0;
            return 0.0;
        }
        let dt = dt.min(Self::MAX_STEP_SECONDS);
        self.samples[self.sample_next % Self::SAMPLE_COUNT] = dt;
        self.sample_next += 1;
        if self.sample_count < Self::SAMPLE_COUNT {
            self.sample_count += 1;
        }
        let sum: f64 = self.samples[..self.sample_count].iter().sum();
        let step = sum / self.sample_count as f64;
        store_step(self, step);
        step
    }

    fn advance_world(&mut self, dt: f64, mut step: f64) {
        if self.world_us < 0 {
            if self.game_version != 0 && self.player_blocks() {
                return;
            }
            self.world_us = 0;
            return;
        }
        if !self.realtime {
            step = dt.min(Self::MAX_STEP_SECONDS);
        }
        self.world_us += (step * 1e6 + 0.5) as i64;
    }

    fn player_blocks(&self) -> bool {
        match self.player {
            None => true,
            Some(pos) => pos[0].abs() + pos[2].abs() < 1.0,
        }
    }
}

// Explicit limits are 30–360 Hz; the legacy FPS60 setting supplies the default.
impl FrameStep {
    pub fn set_monitor_hz(&mut self, hz: Option<f64>) {
        self.monitor_hz = hz;
    }

    /// Pacer period before the overlay's 60 Hz cap.
    pub fn cap_ns(&mut self) -> Result<u64> {
        refresh(self);
        let mut hz = match self.limit {
            FrameLimit::Hz(rate) => f64::from(rate),
            FrameLimit::Display => self.monitor_hz.unwrap_or(0.0),
            FrameLimit::Unread => 60.0,
        };
        if hz < f64::from(Self::MIN_LIMIT_HZ) {
            hz = 60.0;
        }
        if hz > f64::from(Self::MAX_LIMIT_HZ) {
            hz = f64::from(Self::MAX_LIMIT_HZ);
        }
        Ok((1e9 / hz + 0.5) as u64)
    }

    /// The overlay's shown limit, capped at 60 Hz when the real-time step is off.
    pub fn limit_hz(&self) -> Result<f64> {
        let rate = match self.limit {
            FrameLimit::Unread => return Ok(0.0),
            FrameLimit::Hz(rate) => f64::from(rate),
            FrameLimit::Display => self.monitor_hz.unwrap_or(0.0),
        };
        let mut rate = if rate < f64::from(Self::MIN_LIMIT_HZ) {
            60.0
        } else {
            rate
        };
        if !self.realtime && rate > 60.0 {
            rate = 60.0;
        }
        if rate > f64::from(Self::MAX_LIMIT_HZ) {
            rate = f64::from(Self::MAX_LIMIT_HZ);
        }
        Ok(rate)
    }
}

fn refresh(step: &mut FrameStep) {
    let version = step.settings.version();
    if step.limit_read && version == step.limit_seen {
        return;
    }
    step.limit_read = true;
    step.limit_seen = version;
    let next = parse_limit(step);
    if next == step.limit {
        return;
    }
    step.limit = next;
    if let Some(id) = fps60(step) {
        step.patches.switch(id, !matches!(next, FrameLimit::Hz(30)));
    }
}

fn parse_limit(step: &FrameStep) -> FrameLimit {
    let current = get_name(&step.settings, "TOTK_FPS_LIMIT");
    if current.as_deref().map(str::is_empty).unwrap_or(true) {
        let old = get_name(&step.settings, "TOTK_FPS60");
        return if old.as_deref() == Some("0") {
            FrameLimit::Hz(30)
        } else {
            FrameLimit::Hz(60)
        };
    }
    let text = current.unwrap_or_default();
    if text == "display" {
        return FrameLimit::Display;
    }
    if let Some(rate) = parse_i32_full(&text) {
        if (30..=360).contains(&rate) {
            return FrameLimit::Hz(rate as u32);
        }
    }
    FrameLimit::Hz(60)
}

fn fps60(step: &mut FrameStep) -> Option<PatchId> {
    if !step.fps60_ready {
        step.fps60 = step.patches.id("fps60");
        step.fps60_ready = true;
    }
    step.fps60
}
