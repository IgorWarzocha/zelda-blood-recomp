//! Merged Switch pad: gamepad, bindings, mouse camera, block, and menu.

mod merge;

use crate::clock;
use crate::hold;
use crate::keyboard::KeyboardMouse;
use crate::map::{InputMap, KeyId, NpadButtons, PadFaceLabel, PadId, PadLayout, Stick};

/// Gamepad, bind refresh, and the two input gates.
pub struct Sampler;

impl Sampler {
    pub fn new() -> Self {
        Self
    }

    pub fn poll(&mut self) -> NpadSample {
        merge::poll(true)
    }

    pub fn poll_ui(&mut self) -> NpadSample {
        merge::poll(false)
    }

    pub fn set_present_clock(&self, frames: u64, ticks: u64, world_us: i64) {
        clock::set(frames, ticks, world_us);
    }

    /// Refresh mouse sampling after a physical present without inventing game
    /// ticks or a world-clock start from the host's wall clock.
    pub fn set_present_frame(&self, frames: u64) {
        clock::set_frame(frames);
    }

    pub fn block(&mut self, on: bool) {
        hold::set_text(if on { 1 } else { 2 });
        KeyboardMouse.cursor_update();
    }

    pub fn menu(&mut self, open: bool) {
        hold::set_menu(if open { 1 } else { 2 });
        if open {
            KeyboardMouse.cursor_update();
        } else {
            KeyboardMouse.menu_closed();
        }
    }

    pub fn take_menu_edge(&mut self) -> bool {
        merge::edges().0
    }

    pub fn take_overlay_edge(&mut self) -> bool {
        merge::edges().1
    }

    pub fn pad_read(&mut self) -> Option<PadRead> {
        let sample = self.poll_ui();
        state::lock().layout.map(|_| PadRead {
            buttons: sample.buttons,
            left: sample.left,
        })
    }

    pub fn pad_layout(&self) -> Option<PadLayout> {
        state::lock().layout
    }

    pub fn pad_label(&self, pad: crate::map::PadId) -> PadFaceLabel {
        crate::window::pad::label(pad)
    }

    pub fn snapshot(&mut self) -> InputMap {
        let mut state = state::lock();
        state.refresh_binds();
        state.map
    }

    pub fn capture(&mut self, reset: bool) -> Capture {
        capture::capture(reset)
    }

    pub fn rumble(&mut self, rumble: Rumble) -> bool {
        rumble::play(rumble.low, rumble.high, rumble.duration_ms)
    }

    pub fn rumble_hd(&mut self, sides: [[f32; 4]; 2], duration_ms: u32) -> bool {
        rumble::play_hd(sides, duration_ms)
    }

    pub fn rumble_triggers_enabled(&self) -> bool {
        rumble::triggers_enabled()
    }

    pub fn start_motion(&mut self) {
        motion::start();
    }

    pub fn motion_enabled(&self) -> bool {
        motion::enabled()
    }

    pub fn motion_available(&self) -> bool {
        motion::available()
    }

    pub fn cursor_allowed(&self) -> bool {
        hold::cursor_allowed()
    }
}

pub fn rumble_motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    rumble::motor(amplitude, curve, strength)
}

impl From<i32> for SampleGate {
    fn from(state: i32) -> Self {
        match state {
            1 => Self::Blocked,
            2 => Self::AwaitRelease,
            _ => Self::Live,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NpadSample {
    pub buttons: NpadButtons,
    pub left: Stick,
    pub right: Stick,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PadRead {
    pub buttons: NpadButtons,
    pub left: Stick,
}

/// `Live` passes input through. `Blocked` is text entry or the menu.
/// `AwaitRelease` ends on the first poll with nothing held.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SampleGate {
    Live,
    Blocked,
    AwaitRelease,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capture {
    None,
    Key(KeyId),
    Pad(PadId),
    Cancel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rumble {
    pub low: u16,
    pub high: u16,
    pub duration_ms: u32,
}

mod capture {
// Edge of a key, pad button, or Esc since the last call.

use super::state::{self, Merge};
use super::Capture;
use crate::keyboard::KeyboardMouse;
use crate::map::{KEY_COUNT, KeyId, PAD_COUNT, PadId};
use crate::window::pad;
use crate::window::pad_read;

pub fn capture(reset: bool) -> Capture {
    let mut state = state::lock();
    let keyboard = KeyboardMouse;
    let foreground = keyboard.foreground();
    let mut keys = [false; KEY_COUNT];
    if foreground {
        crate::keyboard::snapshot_keys(&mut keys);
    }
    let escape = foreground && keyboard.escape_down();
    drop(keyboard);
    let pads = {
        let mut pad = pad::lock();
        pad_read::read(&mut pad)
            .map(|physical| physical.down)
            .unwrap_or([false; PAD_COUNT])
    };
    let found = if reset {
        Capture::None
    } else {
        edge(&state, &keys, &pads, escape)
    };
    state.prev_keys = keys;
    state.prev_pads = pads;
    state.prev_esc = escape;
    found
}

fn edge(
    state: &Merge,
    keys: &[bool; KEY_COUNT],
    pads: &[bool; PAD_COUNT],
    escape: bool,
) -> Capture {
    if escape && !state.prev_esc {
        return Capture::Cancel;
    }
    for index in 1..KEY_COUNT {
        if keys[index] && !state.prev_keys[index] {
            return Capture::Key(KeyId::from_raw(index as u8).unwrap_or(KeyId::NONE));
        }
    }
    for index in 1..PAD_COUNT {
        if pads[index] && !state.prev_pads[index] {
            return Capture::Pad(PadId::from_raw(index as u8).unwrap_or(PadId::NONE));
        }
    }
    Capture::None
}
}

mod motion {
// 250 Hz sensor thread. With motion off, it feeds nothing.

use std::sync::Once;
use std::thread;
use std::time::Duration;

use crate::clock;
use crate::envset;
use crate::motion::{MotionFusion, switch_frame_from_sdl};
use crate::window::pad::{self, Mode};
use crate::window::pad_read;

pub fn start() {
    static START: Once = Once::new();
    START.call_once(|| {
        if !envset::boolean("MOTION") {
            eprintln!("input: motion off (TOTK_MOTION=0); it can be turned on while the game runs");
        }
        let mode = {
            let mut pad = pad::lock();
            pad_read::read(&mut pad);
            pad.mode
        };
        if mode != Mode::Gamepad {
            return;
        }
        if thread::Builder::new()
            .name("motion".into())
            .spawn(run)
            .is_err()
        {
            eprintln!("input: cannot start the motion thread");
        }
    });
}

fn run() {
    loop {
        thread::sleep(Duration::from_millis(4));
        let sample = {
            let mut pad = pad::lock();
            pad_read::sensors(&mut pad)
        };
        if !envset::boolean("MOTION") {
            continue;
        }
        if let Some((acc, gyro)) = sample {
            let axes = switch_frame_from_sdl(acc, gyro);
            MotionFusion::gamepad().feed(axes.acc_g, axes.gyro_rad_s, clock::monotonic_ns());
        }
    }
}

pub fn enabled() -> bool {
    envset::boolean("MOTION")
}

pub fn available() -> bool {
    let pad = pad::lock();
    pad_read::has_motion(&pad)
}
}

mod rumble {
// Motor curve, and whether the open pad accepted a rumble.

use crate::envset;
use crate::window::pad;
use crate::window::pad_read;

pub fn motor(amplitude: f32, curve: f32, strength: f32) -> u16 {
    if !(amplitude > 0.0) || !(strength > 0.0) {
        return 0;
    }
    let shaped = amplitude.min(1.0).powf(curve) * strength * 65535.0 + 0.5;
    if shaped >= 65535.0 {
        65535
    } else {
        shaped as u16
    }
}

pub fn play(low: u16, high: u16, duration_ms: u32) -> bool {
    let mut pad = pad::lock();
    pad_read::rumble(&mut pad, low, high, duration_ms)
}

pub fn play_hd(sides: [[f32; 4]; 2], duration_ms: u32) -> bool {
    let mut pad = pad::lock();
    pad_read::rumble_hd(&mut pad, sides, duration_ms)
}

pub fn triggers_enabled() -> bool {
    envset::boolean("RUMBLE_TRIGGERS")
}
}

mod state {
// Merge state owned by the sampler: bindings, mouse-ignore, and capture edges.

use std::sync::{Mutex, OnceLock};

use crate::map::{ChordLatch, InputMap, KEY_COUNT, KeyId, PAD_COUNT, PadLayout, Stick, configure};

pub struct Merge {
    pub map: InputMap,
    pub binds: String,
    pub layout: Option<PadLayout>,
    pub was_captured: bool,
    pub mouse_ignore: [bool; KEY_COUNT],
    pub camera_frame: Option<u64>,
    pub camera_t0: u64,
    pub camera_held: Stick,
    pub combo: ChordLatch,
    pub overlay: ChordLatch,
    pub menu_edge: bool,
    pub overlay_edge: bool,
    pub prev_keys: [bool; KEY_COUNT],
    pub prev_pads: [bool; PAD_COUNT],
    pub prev_esc: bool,
    pub script: crate::script::Script,
}

impl Merge {
    pub fn new() -> Self {
        Self {
            map: crate::map::defaults(),
            binds: String::new(),
            layout: None,
            was_captured: false,
            mouse_ignore: [false; KEY_COUNT],
            camera_frame: None,
            camera_t0: 0,
            camera_held: Stick::NEUTRAL,
            combo: ChordLatch::default(),
            overlay: ChordLatch::default(),
            menu_edge: false,
            overlay_edge: false,
            prev_keys: [false; KEY_COUNT],
            prev_pads: [false; PAD_COUNT],
            prev_esc: false,
            script: crate::script::Script::new(),
        }
    }

    pub fn refresh_binds(&mut self) {
        let mut text = String::new();
        for raw in 0..crate::map::Action::COUNT as u8 {
            let Some(action) = crate::map::Action::from_raw(raw) else {
                continue;
            };
            let Some(name) = crate::map::action_name(action) else {
                continue;
            };
            text.push_str(&crate::envset::get(&format!("BIND_{name}")).unwrap_or_default());
            text.push('\n');
        }
        if text != self.binds {
            self.binds = text;
            configure(&mut self.map);
        }
    }
}

pub fn lock() -> std::sync::MutexGuard<'static, Merge> {
    static MERGE: OnceLock<Mutex<Merge>> = OnceLock::new();
    MERGE
        .get_or_init(|| Mutex::new(Merge::new()))
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

pub fn ignore_mouse(state: &mut Merge, down: &mut [bool; KEY_COUNT], captured: bool) {
    for key in [
        KeyId::MOUSE_L,
        KeyId::MOUSE_R,
        KeyId::MOUSE_M,
        KeyId::MOUSE_X1,
        KeyId::MOUSE_X2,
    ] {
        let index = key.index();
        if captured && !state.was_captured {
            state.mouse_ignore[index] = down[index];
        }
        if !down[index] {
            state.mouse_ignore[index] = false;
        }
        if !captured || state.mouse_ignore[index] {
            down[index] = false;
        }
    }
    state.was_captured = captured;
}
}
