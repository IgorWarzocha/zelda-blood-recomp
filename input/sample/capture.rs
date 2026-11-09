//! Edge of a key, pad button, or Esc since the last call.

use super::state::{self, Merge};
use super::types::Capture;
use crate::keyboard::KeyboardMouse;
use crate::map::{KEY_COUNT, KeyId, PAD_COUNT, PadId};
use crate::window::pad;
use crate::window::pad_read;

pub fn capture(reset: bool) -> Capture {
    let mut state = state::lock();
    let mut keyboard = KeyboardMouse;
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
