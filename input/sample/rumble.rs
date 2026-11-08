//! Motor curve, and whether the open pad accepted a rumble.

use crate::envset;
use crate::window::pad;
use crate::window::pad_read;

pub fn motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    if !(amplitude > 0.0) || !(strength > 0.0) {
        return 0;
    }
    let shaped = amplitude.min(1.0).powf(curve) * strength * 65535.0 + 0.5;
    if shaped >= 65535.0 { 65535 } else { shaped as u16 }
}

pub fn play(low: u16, high: u16, duration_ms: u32) -> bool {
    let pad = pad::lock();
    pad_read::rumble(&pad, low, high, duration_ms)
}

pub fn triggers_enabled() -> bool {
    envset::boolean("RUMBLE_TRIGGERS")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_positive_amplitude_is_silent() {
        assert_eq!(motor(0.0, 1.0, 1.0), 0);
        assert_eq!(motor(1.0, 1.0, 1.0), 65535);
    }
}
