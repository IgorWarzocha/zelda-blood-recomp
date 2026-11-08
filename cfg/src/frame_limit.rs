//! `TOTK_FPS_LIMIT` and the pacer period.
//!
//! Whole rates from 30 to 360 are accepted. Unset, `TOTK_FPS60=0` means 30 and
//! anything else means 60. A limit of 30 switches `fps60` off. [`FrameStep::cap_ns`]
//! does not apply the overlay's 60 cap; [`FrameStep::limit_hz`] does, when the
//! real-time step is off.

use crate::error::Result;
use crate::frame_rate::{FrameLimit, FrameStep};
use crate::lookup::get_name;
use crate::patches::PatchId;
use crate::text::parse_i32_full;

impl FrameStep {
    pub fn set_monitor_hz(&mut self, hz: Option<f64>) {
        self.monitor_hz = hz;
    }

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

pub(crate) fn refresh(step: &mut FrameStep) {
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
