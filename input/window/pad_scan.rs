//! Open the first gamepad, and the virtual pad from `TOTK_TEST_PAD`.
//! A Valve controller that Steam Input also represents is opened only for its gyro.

use sdl3_sys::gamepad::{
    SDL_CloseGamepad, SDL_GAMEPAD_BUTTON_EAST, SDL_GAMEPAD_BUTTON_LABEL_A,
    SDL_GAMEPAD_BUTTON_LABEL_B, SDL_GAMEPAD_BUTTON_LABEL_CIRCLE, SDL_GAMEPAD_BUTTON_LABEL_CROSS,
    SDL_GAMEPAD_BUTTON_LABEL_SQUARE, SDL_GAMEPAD_BUTTON_LABEL_TRIANGLE, SDL_GAMEPAD_BUTTON_LABEL_X,
    SDL_GAMEPAD_BUTTON_LABEL_Y, SDL_GAMEPAD_BUTTON_NORTH, SDL_GAMEPAD_BUTTON_SOUTH,
    SDL_GAMEPAD_BUTTON_WEST, SDL_Gamepad, SDL_GamepadHasSensor, SDL_GetGamepadButtonLabel,
    SDL_GetGamepadName, SDL_GetGamepadProperties, SDL_GetGamepadSteamHandle, SDL_GetGamepadVendor,
    SDL_GetGamepads, SDL_OpenGamepad, SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN,
};
use sdl3_sys::init::{SDL_INIT_GAMEPAD, SDL_Init};
use sdl3_sys::properties::SDL_GetBooleanProperty;
use sdl3_sys::sensor::{SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO};
use sdl3_sys::stdinc::SDL_free;

use super::log::{c_string, sdl_error};
use super::pad::{Mode, Pad};
use super::pad_read;
use super::steam_pads;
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
    // calls below stay under the pad lock. The ignore-list hint has to land first:
    // gamepad init reads it.
    steam_pads::release_valve_ignore_list();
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
    let gone = pad.raw != 0 && !pad_read::button_connected(pad);
    close(pad, gone);
    let mut count = 0;
    let ids = unsafe { SDL_GetGamepads(&mut count) };
    if ids.is_null() {
        pad.seen_n = 0;
        return;
    }
    let list = unsafe { std::slice::from_raw_parts(ids, count as usize) };
    remember(pad, list);
    let mut opened = Vec::with_capacity(list.len());
    for id in list {
        let raw = unsafe { SDL_OpenGamepad(*id) };
        if raw.is_null() {
            continue;
        }
        let vendor = unsafe { SDL_GetGamepadVendor(raw) };
        let steam = unsafe { SDL_GetGamepadSteamHandle(raw) };
        let sensors = unsafe {
            SDL_GamepadHasSensor(raw, SDL_SENSOR_GYRO)
                && SDL_GamepadHasSensor(raw, SDL_SENSOR_ACCEL)
        };
        opened.push(Opened {
            raw: raw as usize,
            vendor,
            steam,
            sensors,
        });
    }
    unsafe { SDL_free(ids as *mut _) };
    select(pad, opened);
    if pad.raw == 0 {
        return;
    }
    describe(pad);
}

struct Opened {
    raw: usize,
    vendor: u16,
    steam: u64,
    sensors: bool,
}

/// A gamepad id that was not in the last scan. Used when a Steam Input pad is
/// already open and its Valve controller shows up afterwards.
pub(super) fn valve_arrived(pad: &Pad) -> bool {
    let mut count = 0;
    let ids = unsafe { SDL_GetGamepads(&mut count) };
    if ids.is_null() {
        return false;
    }
    let list = unsafe { std::slice::from_raw_parts(ids, count as usize) };
    let fresh = list
        .iter()
        .any(|id| !pad.seen[..pad.seen_n as usize].contains(&id.0));
    unsafe { SDL_free(ids as *mut _) };
    fresh
}

fn remember(pad: &mut Pad, ids: &[sdl3_sys::joystick::SDL_JoystickID]) {
    let n = ids.len().min(pad.seen.len());
    for (slot, id) in ids.iter().take(n).enumerate() {
        pad.seen[slot] = id.0;
    }
    pad.seen_n = n as u8;
}

fn close(pad: &mut Pad, announce: bool) {
    let had = pad.raw != 0;
    if pad.motion != 0 {
        unsafe { SDL_CloseGamepad(pad.motion as *mut SDL_Gamepad) };
        pad.motion = 0;
    }
    if pad.raw != 0 {
        unsafe { SDL_CloseGamepad(pad.raw as *mut SDL_Gamepad) };
        pad.raw = 0;
    }
    pad.steam = 0;
    pad.raw_sensors = false;
    pad.rumble = false;
    pad.east_a = false;
    pad.labels = [PadFaceLabel::None; 4];
    pad_read::forget_sensors(pad);
    if announce && had {
        eprintln!("input: gamepad disconnected");
    }
}

fn select(pad: &mut Pad, opened: Vec<Opened>) {
    let stand_in = opened.iter().any(|pad| pad.steam != 0);
    let button_at = opened
        .iter()
        .position(|pad| !steam_pads::motion_only(pad.vendor, pad.steam, stand_in));
    let motion_at = button_at.and_then(|button_at| {
        let button = &opened[button_at];
        if button.steam == 0 || button.sensors {
            return None;
        }
        let with_sensors = opened.iter().position(|pad| {
            steam_pads::motion_only(pad.vendor, pad.steam, true) && pad.sensors
        });
        if with_sensors.is_none() {
            if let Some(silent) = opened
                .iter()
                .find(|pad| steam_pads::motion_only(pad.vendor, pad.steam, true))
            {
                eprintln!(
                    "input: \"{}\": no motion sensors through SDL, so motion controls can't read it; its buttons come through Steam Input's pad",
                    gamepad_name(silent.raw)
                );
            }
        }
        with_sensors
    });
    let keep_button = button_at.map(|index| opened[index].raw).unwrap_or(0);
    let keep_motion = motion_at.map(|index| opened[index].raw).unwrap_or(0);
    pad.steam = button_at.map(|index| opened[index].steam).unwrap_or(0);
    for candidate in &opened {
        if candidate.raw != keep_button && candidate.raw != keep_motion {
            unsafe { SDL_CloseGamepad(candidate.raw as *mut SDL_Gamepad) };
        }
    }
    pad.raw = keep_button;
    pad.motion = keep_motion;
    if keep_motion != 0 {
        eprintln!(
            "input: \"{}\": motion only, its buttons come through Steam Input's pad",
            gamepad_name(keep_motion)
        );
    }
}

fn gamepad_name(raw: usize) -> String {
    let name = c_string(unsafe { SDL_GetGamepadName(raw as *mut SDL_Gamepad) });
    if name.is_empty() {
        "gamepad".to_string()
    } else {
        name
    }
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
    pad.raw_sensors = motion;
    eprintln!(
        "input: gamepad \"{}\" ({}, {}{}, east button {})",
        c_string(unsafe { SDL_GetGamepadName(raw) }),
        if pad.rumble { "rumble" } else { "no rumble" },
        if motion {
            "gyro and accelerometer"
        } else if pad.motion != 0 {
            "gyro on the Valve controller"
        } else {
            "no motion sensors"
        },
        if pad.steam != 0 {
            ", Steam Input's"
        } else {
            ""
        },
        if pad.east_a {
            "labelled A"
        } else {
            "not labelled A"
        }
    );
}
