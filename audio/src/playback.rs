//! Ring cursor and the device pace. `output_push` and `audio_mixer_pace_ns`.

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
    rate: i32,
    now_ns: u64,
) -> Pace {
    if !device_ok || !playing || pulled_ns == 0 || now_ns.saturating_sub(pulled_ns) > stall_ns {
        return Pace::Timer;
    }
    if queued < target as u64 {
        return Pace::Now;
    }
    let mut wait = (queued - target as u64 + 1) * 1_000_000_000 / rate.max(1) as u64;
    if wait < 500_000 {
        wait = 500_000;
    }
    Pace::WaitNs(wait)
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
