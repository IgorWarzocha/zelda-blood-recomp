//! Punctuation character for the active layout.
//!
//! Before SDL video is up, the US position is used. Afterwards SDL reports the
//! layout, and a scancode-named keycode is not a character.

use std::sync::atomic::{AtomicBool, Ordering};

use sdl3_sys::keyboard::SDL_GetKeyFromScancode;
use sdl3_sys::keycode::{SDL_Keymod, SDLK_SCANCODE_MASK};
use sdl3_sys::scancode::SDL_SCANCODE_UNKNOWN;

use super::scancode::of_key;
use crate::map::KeyId;

static VIDEO: AtomicBool = AtomicBool::new(false);

pub fn set_video(ready: bool) {
    VIDEO.store(ready, Ordering::Release);
}

pub fn key_char(key: KeyId) -> Option<char> {
    if !(KeyId::MINUS.raw()..=KeyId::GRAVE.raw()).contains(&key.raw()) {
        return None;
    }
    if VIDEO.load(Ordering::Acquire) {
        return sdl_char(key);
    }
    us_char(key)
}

fn us_char(key: KeyId) -> Option<char> {
    Some(if key == KeyId::MINUS {
        '-'
    } else if key == KeyId::EQUALS {
        '='
    } else if key == KeyId::LBRACKET {
        '['
    } else if key == KeyId::RBRACKET {
        ']'
    } else if key == KeyId::SEMICOLON {
        ';'
    } else if key == KeyId::APOSTROPHE {
        '\''
    } else if key == KeyId::COMMA {
        ','
    } else if key == KeyId::PERIOD {
        '.'
    } else if key == KeyId::SLASH {
        '/'
    } else if key == KeyId::BACKSLASH {
        '\\'
    } else if key == KeyId::GRAVE {
        '`'
    } else {
        return None;
    })
}

fn sdl_char(key: KeyId) -> Option<char> {
    let code = of_key(key);
    if code == SDL_SCANCODE_UNKNOWN {
        return None;
    }
    // Safety: video is initialized. SDL does not retain the arguments. The C runtime
    // also calls this off the window thread.
    let keycode = unsafe { SDL_GetKeyFromScancode(code, SDL_Keymod(0), false) };
    if keycode.0 & SDLK_SCANCODE_MASK.0 != 0 {
        return None;
    }
    char::from_u32(keycode.0)
}
