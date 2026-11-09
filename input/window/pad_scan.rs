//! Open the first gamepad, and the virtual pad from `TOTK_TEST_PAD`.

use sdl3_sys::gamepad::{
    SDL_CloseGamepad, SDL_GAMEPAD_BUTTON_EAST, SDL_GAMEPAD_BUTTON_LABEL_A,
    SDL_GAMEPAD_BUTTON_LABEL_B, SDL_GAMEPAD_BUTTON_LABEL_CIRCLE, SDL_GAMEPAD_BUTTON_LABEL_CROSS,
    SDL_GAMEPAD_BUTTON_LABEL_SQUARE, SDL_GAMEPAD_BUTTON_LABEL_TRIANGLE, SDL_GAMEPAD_BUTTON_LABEL_X,
    SDL_GAMEPAD_BUTTON_LABEL_Y, SDL_GAMEPAD_BUTTON_NORTH, SDL_GAMEPAD_BUTTON_SOUTH,
    SDL_GAMEPAD_BUTTON_WEST, SDL_Gamepad, SDL_GamepadConnected, SDL_GamepadHasSensor,
    SDL_GetGamepadButtonLabel, SDL_GetGamepadName, SDL_GetGamepadProperties, SDL_GetGamepads,
    SDL_OpenGamepad, SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN,
};
use sdl3_sys::init::{SDL_INIT_GAMEPAD, SDL_Init};
use sdl3_sys::properties::SDL_GetBooleanProperty;
use sdl3_sys::sensor::{SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO};
use sdl3_sys::stdinc::SDL_free;

use super::log::{c_string, sdl_error};
use super::pad::{Mode, Pad};
use super::virtual_pad::attach_test_pad;
use crate::envset;
use crate::map::PadFaceLabel;

pub fn ensure(pad: &mut Pad) {
    if pad.mode != Mode::Unstarted {
        return;
    }
    if envset::input_disabled() {
        pad.mode = Mode::Disabled;
        eprintln!("input: disabled (TOTK_INPUT=none)");
        return;
    }
    // Safety: SDL_Init is process-wide and may run off the video thread. The gamepad
    // calls below stay under the pad lock.
    let ok = unsafe { SDL_Init(SDL_INIT_GAMEPAD) };
    if !ok {
        eprintln!(
            "input: SDL gamepad init failed ({}), keyboard only",
            sdl_error()
        );
        pad.mode = Mode::Keyboard;
        return;
    }
    pad.mode = Mode::Gamepad;
    attach_test_pad(pad);
    scan(pad);
    if pad.raw == 0 {
        eprintln!("input: no gamepad (keyboard only until one is connected)");
    }
}

pub fn scan(pad: &mut Pad) {
    if pad.raw != 0 && unsafe { SDL_GamepadConnected(pad.raw as *mut SDL_Gamepad) } {
        return;
    }
    if pad.raw != 0 {
        unsafe { SDL_CloseGamepad(pad.raw as *mut SDL_Gamepad) };
        pad.raw = 0;
        pad.sensor_id = 0;
        pad.sensor_ok = false;
        pad.labels = [PadFaceLabel::None; 4];
        eprintln!("input: gamepad disconnected");
    }
    let mut count = 0;
    let ids = unsafe { SDL_GetGamepads(&mut count) };
    if !ids.is_null() {
        let list = unsafe { std::slice::from_raw_parts(ids, count as usize) };
        for id in list {
            let opened = unsafe { SDL_OpenGamepad(*id) };
            if !opened.is_null() {
                pad.raw = opened as usize;
                break;
            }
        }
        unsafe { SDL_free(ids as *mut _) };
    }
    if pad.raw == 0 {
        return;
    }
    describe(pad);
}

fn describe(pad: &mut Pad) {
    let raw = pad.raw as *mut SDL_Gamepad;
    pad.rumble = unsafe {
        SDL_GetBooleanProperty(
            SDL_GetGamepadProperties(raw),
            SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN,
            false,
        )
    };
    pad.east_a = unsafe {
        SDL_GetGamepadButtonLabel(raw, SDL_GAMEPAD_BUTTON_EAST) == SDL_GAMEPAD_BUTTON_LABEL_A
    };
    let faces = [
        SDL_GAMEPAD_BUTTON_SOUTH,
        SDL_GAMEPAD_BUTTON_EAST,
        SDL_GAMEPAD_BUTTON_WEST,
        SDL_GAMEPAD_BUTTON_NORTH,
    ];
    for (index, button) in faces.into_iter().enumerate() {
        let label = unsafe { SDL_GetGamepadButtonLabel(raw, button) };
        pad.labels[index] = if label == SDL_GAMEPAD_BUTTON_LABEL_A {
            PadFaceLabel::A
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_B {
            PadFaceLabel::B
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_X {
            PadFaceLabel::X
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_Y {
            PadFaceLabel::Y
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_CROSS {
            PadFaceLabel::Cross
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_CIRCLE {
            PadFaceLabel::Circle
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_SQUARE {
            PadFaceLabel::Square
        } else if label == SDL_GAMEPAD_BUTTON_LABEL_TRIANGLE {
            PadFaceLabel::Triangle
        } else {
            PadFaceLabel::None
        };
    }
    let motion = unsafe {
        SDL_GamepadHasSensor(raw, SDL_SENSOR_GYRO) && SDL_GamepadHasSensor(raw, SDL_SENSOR_ACCEL)
    };
    eprintln!(
        "input: gamepad \"{}\" ({}, {}, east button {})",
        c_string(unsafe { SDL_GetGamepadName(raw) }),
        if pad.rumble { "rumble" } else { "no rumble" },
        if motion {
            "gyro and accelerometer"
        } else {
            "no motion sensors"
        },
        if pad.east_a {
            "labelled A"
        } else {
            "not labelled A"
        }
    );
}
