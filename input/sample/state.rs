//! Merge state owned by the sampler: bindings, mouse-ignore, and capture edges.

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
