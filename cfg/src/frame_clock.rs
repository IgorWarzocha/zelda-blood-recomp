//! The moving average, the world clock, and the 60 Hz tick counter.
//!
//! One present with the real-time step stores `seconds` as `f32` for the game
//! clock. The world clock adds the `f64` sample on an averaged frame, and adds
//! nothing across a reset gap. Without the step, the world clock uses the
//! display gap, clamped to [`FrameStep::MAX_STEP_SECONDS`].

use crate::error::Result;
use crate::frame_limit;
use crate::frame_rate::{FrameStep, WorldClock};

pub(crate) fn store_step(step: &mut FrameStep, seconds: f64) {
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
        frame_limit::refresh(self);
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
