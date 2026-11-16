//! Ring cursor and the device pace. `output_push` and `audio_mixer_fill`.
//!
//! While the device is pulling, one frame is due each frame period, nudged by
//! at most 5% toward the output target. Several frames back to back are only
//! for a nearly empty queue: a large device period otherwise clicks at every
//! frame edge.

use crate::mixer::{Pace, RING_FRAMES};

pub fn prefill_blocks(text: &str) -> i32 {
    if text.is_empty() {
        return 4;
    }
    let Ok(ms) = text.parse::<f64>() else {
        return -1;
    };
    if !(ms >= 0.0) || ms > 500.0 {
        return -1;
    }
    (ms / 5.0).ceil() as i32
}

pub fn pace(
    device_ok: bool,
    playing: bool,
    pulled_ns: u64,
    stall_ns: u64,
    queued: u64,
    target: i32,
    period: i32,
    frame: i32,
    rate: i32,
    now_ns: u64,
) -> Pace {
    if !device_ok || !playing || pulled_ns == 0 || now_ns.saturating_sub(pulled_ns) > stall_ns {
        return Pace::Timer;
    }
    let have = queued as i64;
    let target = target.max(0) as i64;
    let period = if period > 0 {
        period as i64
    } else {
        frame.max(1) as i64
    };
    let block = frame.max(1) as i64;
    if have > target + 2 * period {
        let extra = (have - target - period) as u64;
        let mut wait = extra.saturating_mul(1_000_000_000) / rate.max(1) as u64;
        if wait < 500_000 {
            wait = 500_000;
        }
        return Pace::WaitNs(wait);
    }
    // A steady queue sits between target - period/2 and target + period/2.
    // Refill immediately more than half a period and two blocks under that
    // low point (start or underrun). The default target is two periods, so
    // that line is target - period - 2 * block. Above it, only the 5% nudge.
    if have < target - period - 2 * block || have < 2 * block {
        return Pace::Now;
    }
    let denom = if target > 0 { target } else { 1 };
    let err = (have - target) as f64 / denom as f64;
    let nudge = (err * 0.1).clamp(-0.05, 0.05);
    Pace::Even((1_000.0 * (1.0 + nudge)).round() as u16)
}

pub fn push(ring: &mut [f32], write: u64, interleaved: &[f32]) -> u64 {
    let frames = interleaved.len() / 2;
    for index in 0..frames {
        let slot = ((write + index as u64) % RING_FRAMES as u64) as usize;
        ring[2 * slot] = interleaved[2 * index];
        ring[2 * slot + 1] = interleaved[2 * index + 1];
    }
    write + frames as u64
}
