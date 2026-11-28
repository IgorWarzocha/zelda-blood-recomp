//! Translate between SDL scancodes, key ids, and layout-dependent punctuation.

use std::sync::atomic::{AtomicBool, Ordering};

use sdl3_sys::keyboard::SDL_GetKeyFromScancode;
use sdl3_sys::keycode::{SDL_Keymod, SDLK_SCANCODE_MASK};
use sdl3_sys::scancode::{
    SDL_SCANCODE_0, SDL_SCANCODE_1, SDL_SCANCODE_A, SDL_SCANCODE_APOSTROPHE,
    SDL_SCANCODE_BACKSLASH, SDL_SCANCODE_BACKSPACE, SDL_SCANCODE_CAPSLOCK, SDL_SCANCODE_COMMA,
    SDL_SCANCODE_DELETE, SDL_SCANCODE_DOWN, SDL_SCANCODE_END, SDL_SCANCODE_EQUALS,
    SDL_SCANCODE_ESCAPE, SDL_SCANCODE_F2, SDL_SCANCODE_F3, SDL_SCANCODE_F4, SDL_SCANCODE_F5,
    SDL_SCANCODE_F6, SDL_SCANCODE_F7, SDL_SCANCODE_F8, SDL_SCANCODE_F9, SDL_SCANCODE_F12,
    SDL_SCANCODE_GRAVE, SDL_SCANCODE_HOME, SDL_SCANCODE_INSERT, SDL_SCANCODE_KP_0,
    SDL_SCANCODE_KP_1, SDL_SCANCODE_KP_DIVIDE, SDL_SCANCODE_KP_MINUS, SDL_SCANCODE_KP_MULTIPLY,
    SDL_SCANCODE_KP_PERIOD, SDL_SCANCODE_KP_PLUS, SDL_SCANCODE_LALT, SDL_SCANCODE_LCTRL,
    SDL_SCANCODE_LEFT, SDL_SCANCODE_LEFTBRACKET, SDL_SCANCODE_LSHIFT, SDL_SCANCODE_MINUS,
    SDL_SCANCODE_PAGEDOWN, SDL_SCANCODE_PAGEUP, SDL_SCANCODE_PERIOD, SDL_SCANCODE_RCTRL,
    SDL_SCANCODE_RETURN, SDL_SCANCODE_RIGHT, SDL_SCANCODE_RIGHTBRACKET, SDL_SCANCODE_RSHIFT,
    SDL_SCANCODE_SEMICOLON, SDL_SCANCODE_SLASH, SDL_SCANCODE_SPACE, SDL_SCANCODE_TAB,
    SDL_SCANCODE_UNKNOWN, SDL_SCANCODE_UP, SDL_Scancode,
};

use super::event::Scancode;
use crate::map::{KEY_COUNT, KeyId};

pub fn of_key(key: KeyId) -> SDL_Scancode {
    let id = key.raw();
    let code = if (KeyId::A.raw()..=KeyId::Z.raw()).contains(&id) {
        SDL_SCANCODE_A.0 + i32::from(id - KeyId::A.raw())
    } else if (KeyId::N1.raw()..=KeyId::N9.raw()).contains(&id) {
        SDL_SCANCODE_1.0 + i32::from(id - KeyId::N1.raw())
    } else if (KeyId::NUM1.raw()..=KeyId::NUM9.raw()).contains(&id) {
        SDL_SCANCODE_KP_1.0 + i32::from(id - KeyId::NUM1.raw())
    } else {
        named(key)
    };
    SDL_Scancode(code)
}

pub fn escape() -> Scancode {
    Scancode(SDL_SCANCODE_ESCAPE.0 as u32)
}

pub fn flight() -> Scancode {
    Scancode(SDL_SCANCODE_F8.0 as u32)
}

pub fn f1() -> Scancode {
    Scancode(sdl3_sys::scancode::SDL_SCANCODE_F1.0 as u32)
}

pub fn f10() -> Scancode {
    Scancode(sdl3_sys::scancode::SDL_SCANCODE_F10.0 as u32)
}

pub fn f11() -> Scancode {
    Scancode(sdl3_sys::scancode::SDL_SCANCODE_F11.0 as u32)
}

pub fn key_of(scancode: Scancode) -> KeyId {
    static MAP: std::sync::OnceLock<[u8; 512]> = std::sync::OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut map = [0; 512];
        for raw in 1..KEY_COUNT as u8 {
            let Some(key) = KeyId::from_raw(raw) else {
                continue;
            };
            let code = of_key(key).0;
            if code > 0 && (code as usize) < map.len() {
                map[code as usize] = raw;
            }
        }
        map
    });
    KeyId::from_raw(*map.get(scancode.0 as usize).unwrap_or(&0)).unwrap_or(KeyId::NONE)
}

fn named(key: KeyId) -> i32 {
    let pairs = [
        (KeyId::N0, SDL_SCANCODE_0.0),
        (KeyId::NUM0, SDL_SCANCODE_KP_0.0),
        (KeyId::SPACE, SDL_SCANCODE_SPACE.0),
        (KeyId::TAB, SDL_SCANCODE_TAB.0),
        (KeyId::LSHIFT, SDL_SCANCODE_LSHIFT.0),
        (KeyId::LCTRL, SDL_SCANCODE_LCTRL.0),
        (KeyId::UP, SDL_SCANCODE_UP.0),
        (KeyId::DOWN, SDL_SCANCODE_DOWN.0),
        (KeyId::LEFT, SDL_SCANCODE_LEFT.0),
        (KeyId::RIGHT, SDL_SCANCODE_RIGHT.0),
        (KeyId::ENTER, SDL_SCANCODE_RETURN.0),
        (KeyId::BACKSPACE, SDL_SCANCODE_BACKSPACE.0),
        (KeyId::RSHIFT, SDL_SCANCODE_RSHIFT.0),
        (KeyId::RCTRL, SDL_SCANCODE_RCTRL.0),
        (KeyId::LALT, SDL_SCANCODE_LALT.0),
        (KeyId::CAPSLOCK, SDL_SCANCODE_CAPSLOCK.0),
        (KeyId::INSERT, SDL_SCANCODE_INSERT.0),
        (KeyId::DELETE, SDL_SCANCODE_DELETE.0),
        (KeyId::HOME, SDL_SCANCODE_HOME.0),
        (KeyId::END, SDL_SCANCODE_END.0),
        (KeyId::PAGEUP, SDL_SCANCODE_PAGEUP.0),
        (KeyId::PAGEDOWN, SDL_SCANCODE_PAGEDOWN.0),
        (KeyId::F2, SDL_SCANCODE_F2.0),
        (KeyId::F3, SDL_SCANCODE_F3.0),
        (KeyId::F4, SDL_SCANCODE_F4.0),
        (KeyId::F5, SDL_SCANCODE_F5.0),
        (KeyId::F6, SDL_SCANCODE_F6.0),
        (KeyId::F7, SDL_SCANCODE_F7.0),
        (KeyId::F9, SDL_SCANCODE_F9.0),
        (KeyId::F12, SDL_SCANCODE_F12.0),
        (KeyId::NUM_ADD, SDL_SCANCODE_KP_PLUS.0),
        (KeyId::NUM_SUB, SDL_SCANCODE_KP_MINUS.0),
        (KeyId::NUM_MUL, SDL_SCANCODE_KP_MULTIPLY.0),
        (KeyId::NUM_DIV, SDL_SCANCODE_KP_DIVIDE.0),
        (KeyId::NUM_DECIMAL, SDL_SCANCODE_KP_PERIOD.0),
        (KeyId::MINUS, SDL_SCANCODE_MINUS.0),
        (KeyId::EQUALS, SDL_SCANCODE_EQUALS.0),
        (KeyId::LBRACKET, SDL_SCANCODE_LEFTBRACKET.0),
        (KeyId::RBRACKET, SDL_SCANCODE_RIGHTBRACKET.0),
        (KeyId::SEMICOLON, SDL_SCANCODE_SEMICOLON.0),
        (KeyId::APOSTROPHE, SDL_SCANCODE_APOSTROPHE.0),
        (KeyId::COMMA, SDL_SCANCODE_COMMA.0),
        (KeyId::PERIOD, SDL_SCANCODE_PERIOD.0),
        (KeyId::SLASH, SDL_SCANCODE_SLASH.0),
        (KeyId::BACKSLASH, SDL_SCANCODE_BACKSLASH.0),
        (KeyId::GRAVE, SDL_SCANCODE_GRAVE.0),
    ];
    pairs
        .iter()
        .find(|(id, _)| *id == key)
        .map(|(_, code)| *code)
        .unwrap_or(SDL_SCANCODE_UNKNOWN.0)
}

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
