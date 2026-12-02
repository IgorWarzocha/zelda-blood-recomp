//! One poll: gamepad, keys, mouse camera, script, record, then the two chords.

use super::state::{self, Merge};
use crate::clock::{self, Present};
use crate::envset;
use crate::hold;
use crate::keyboard::KeyboardMouse;
use crate::map::{
    KEY_COUNT, NpadButtons, Stick, StickSide, key_buttons, mouse_stick, pad_buttons,
    pad_layout_pick, pad_stick, stick_from_keys,
};
use crate::script::{self, Clock};
use crate::window::pad::{self, Mode};
use crate::window::pad_read;

const STICK_DIR: i32 = 16384;

pub fn poll(block_game: bool) -> super::NpadSample {
    if let Some(replay) = script::replay::owner() {
        // The host UI is not a guest HID poll and cannot consume this route.
        if !block_game {
            return neutral();
        }
        let present = clock::now();
        let value = replay
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .poll(present.frames);
        script::record(
            value.buttons,
            value.left,
            value.right,
            Clock {
                frames: present.frames,
                ticks: present.ticks,
                world_us: present.world_us,
            },
        );
        return value;
    }
    let mut sample = merge();
    if block_game
        && (hold::blocking(&hold::TEXT, sample.buttons.0)
            || hold::blocking(&hold::MENU, sample.buttons.0))
    {
        return neutral();
    }
    // This game's controllers read bits 16..19 as the D-pad and take stick
    // direction from the axes. The host menu derives the bits after the guest
    // word is built, so a stick can still move that menu.
    if !block_game {
        directions(
            &mut sample.buttons,
            sample.left,
            crate::map::Action::StickLLeft,
        );
        directions(
            &mut sample.buttons,
            sample.right,
            crate::map::Action::StickRLeft,
        );
    }
    sample
}

fn merge() -> super::NpadSample {
    let present = clock::now();
    let mut state = state::lock();
    state.refresh_binds();
    let mode = {
        let mut pad = pad::lock();
        pad_read::read(&mut pad)
            .map(|physical| read_pad(&mut state, physical))
            .zip(Some(pad.mode))
    };
    let (mut buttons, mut left, mut right, mode) = match mode {
        Some((sticks, mode)) => (sticks.0, sticks.1, sticks.2, mode),
        None => {
            state.layout = None;
            let mode = pad::lock().mode;
            (NpadButtons(0), Stick::NEUTRAL, Stick::NEUTRAL, mode)
        }
    };
    if mode == Mode::Keyboard || mode == Mode::Gamepad {
        let mut keys = KeyboardMouse;
        if keys.foreground() {
            let mut down = [false; KEY_COUNT];
            crate::keyboard::snapshot_keys(&mut down);
            state::ignore_mouse(&mut state, &mut down, keys.captured());
            buttons = buttons.union(key_buttons(&state.map, &down));
            let keyboard_left = stick_from_keys(&state.map, &down, StickSide::Left);
            let keyboard_right = stick_from_keys(&state.map, &down, StickSide::Right);
            pick(&mut left, keyboard_left);
            pick(&mut right, keyboard_right);
            pick(&mut right, mouse_camera(&mut state, &mut keys, present));
        }
    }
    let clock = Clock {
        frames: present.frames,
        ticks: present.ticks,
        world_us: present.world_us,
    };
    state
        .script
        .apply(&mut buttons, &mut left, &mut right, clock);
    script::record(buttons, left, right, clock);
    let mut sticks = [left, right];
    if crate::map::menu_gate(
        &mut state.combo,
        hold::MENU.load(std::sync::atomic::Ordering::SeqCst) == 1,
        &mut buttons,
        &mut sticks,
    ) {
        state.menu_edge = true;
    }
    if crate::map::overlay_gate(&mut state.overlay, &mut buttons) {
        state.overlay_edge = true;
    }
    left = sticks[0];
    right = sticks[1];
    super::NpadSample {
        buttons,
        left,
        right,
    }
}

fn read_pad(state: &mut Merge, physical: pad::Physical) -> (NpadButtons, Stick, Stick) {
    let setting = envset::get("PAD_LAYOUT");
    let layout = pad_layout_pick(setting.as_deref(), physical.east_a);
    state.layout = Some(layout);
    let dead = envset::stick_deadzone();
    (
        pad_buttons(&state.map, &physical.down, layout),
        pad_stick(physical.left.0, physical.left.1, dead),
        pad_stick(physical.right.0, physical.right.1, dead),
    )
}

fn pick(current: &mut Stick, candidate: Stick) {
    let have =
        i64::from(current.x) * i64::from(current.x) + i64::from(current.y) * i64::from(current.y);
    let other = i64::from(candidate.x) * i64::from(candidate.x)
        + i64::from(candidate.y) * i64::from(candidate.y);
    if other > have {
        *current = candidate;
    }
}

fn directions(buttons: &mut NpadButtons, stick: Stick, first: crate::map::Action) {
    let base = first as u8;
    if stick.x < -STICK_DIR {
        *buttons = buttons.union(NpadButtons::bit(
            crate::map::Action::from_raw(base).unwrap(),
        ));
    }
    if stick.y > STICK_DIR {
        *buttons = buttons.union(NpadButtons::bit(
            crate::map::Action::from_raw(base + 1).unwrap(),
        ));
    }
    if stick.x > STICK_DIR {
        *buttons = buttons.union(NpadButtons::bit(
            crate::map::Action::from_raw(base + 2).unwrap(),
        ));
    }
    if stick.y < -STICK_DIR {
        *buttons = buttons.union(NpadButtons::bit(
            crate::map::Action::from_raw(base + 3).unwrap(),
        ));
    }
}

fn neutral() -> super::NpadSample {
    super::NpadSample {
        buttons: NpadButtons(0),
        left: Stick::NEUTRAL,
        right: Stick::NEUTRAL,
    }
}

pub fn edges() -> (bool, bool) {
    let mut state = state::lock();
    let edges = (state.menu_edge, state.overlay_edge);
    state.menu_edge = false;
    state.overlay_edge = false;
    edges
}

/// Right-stick sample held for the presented frame the motion arrived in.
fn mouse_camera(state: &mut Merge, keys: &mut KeyboardMouse, present: Present) -> Stick {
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
