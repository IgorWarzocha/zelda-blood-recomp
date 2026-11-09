//! Right-stick sample held for the presented frame the motion arrived in.

use super::state::Merge;
use crate::clock::{self, Present};
use crate::envset;
use crate::keyboard::KeyboardMouse;
use crate::map::{Stick, mouse_stick};

pub fn sample(state: &mut Merge, keys: &mut KeyboardMouse, present: Present) -> Stick {
    if !keys.captured() {
        let _ = keys.take_mouse_delta();
        state.camera_held = Stick::NEUTRAL;
        state.camera_frame = None;
        return Stick::NEUTRAL;
    }
    let now = clock::monotonic_ns();
    let age = state
        .camera_frame
        .map(|_frame| (now.saturating_sub(state.camera_t0)) as f64 / 1e9)
        .unwrap_or(0.0);
    if state.camera_frame != Some(present.frames) {
        let dt = age.clamp(0.004, 0.1);
        let delta = keys.take_mouse_delta();
        state.camera_held = mouse_stick(delta.x, delta.y, dt, envset::mouse_sens());
        state.camera_frame = Some(present.frames);
        state.camera_t0 = now;
    } else if age > 0.1 {
        state.camera_held = Stick::NEUTRAL;
    }
    state.camera_held
}
