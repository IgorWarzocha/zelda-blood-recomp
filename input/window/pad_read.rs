//! Buttons, sticks, rumble, and one sensor sample.

use sdl3_sys::events::SDL_EVENT_GAMEPAD_SENSOR_UPDATE;
use sdl3_sys::events::SDL_SetEventEnabled;
use sdl3_sys::gamepad::{
    SDL_GAMEPAD_AXIS_LEFT_TRIGGER, SDL_GAMEPAD_AXIS_LEFTX, SDL_GAMEPAD_AXIS_LEFTY,
    SDL_GAMEPAD_AXIS_RIGHT_TRIGGER, SDL_GAMEPAD_AXIS_RIGHTX, SDL_GAMEPAD_AXIS_RIGHTY,
    SDL_GAMEPAD_BUTTON_BACK, SDL_GAMEPAD_BUTTON_DPAD_DOWN, SDL_GAMEPAD_BUTTON_DPAD_LEFT,
    SDL_GAMEPAD_BUTTON_DPAD_RIGHT, SDL_GAMEPAD_BUTTON_DPAD_UP, SDL_GAMEPAD_BUTTON_EAST,
    SDL_GAMEPAD_BUTTON_LEFT_PADDLE1, SDL_GAMEPAD_BUTTON_LEFT_PADDLE2,
    SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, SDL_GAMEPAD_BUTTON_LEFT_STICK, SDL_GAMEPAD_BUTTON_NORTH,
    SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1, SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2,
    SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, SDL_GAMEPAD_BUTTON_RIGHT_STICK, SDL_GAMEPAD_BUTTON_SOUTH,
    SDL_GAMEPAD_BUTTON_START, SDL_GAMEPAD_BUTTON_WEST, SDL_Gamepad, SDL_GamepadConnected,
    SDL_GamepadHasSensor, SDL_GetGamepadAxis, SDL_GetGamepadButton, SDL_GetGamepadID,
    SDL_GetGamepadName, SDL_GetGamepadSensorData, SDL_GetGamepadSensorDataRate, SDL_RumbleGamepad,
    SDL_RumbleGamepadTriggers, SDL_SendGamepadEffect, SDL_SetGamepadSensorEnabled,
    SDL_UpdateGamepads,
};
use sdl3_sys::sensor::{SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO};

use super::pad::{Mode, Pad, Physical};
use super::pad_scan::{ensure, scan};
use crate::clock;
use crate::envset;
use crate::map::{PAD_COUNT, PadId};

const TRIGGER_ON: i32 = 16384;
/// Identical gyro bits for longer than this mean the sensor has stopped.
const GYRO_STILL_NS: u64 = 1_200_000_000;
/// Minimum gap between sensor releases.
const GYRO_REARM_GAP_NS: u64 = 3_000_000_000;

pub fn read(pad: &mut Pad) -> Option<Physical> {
    ensure(pad);
    if pad.mode != Mode::Gamepad {
        return None;
    }
    let now = clock::monotonic_ns() / 1_000_000;
    // Same one-second cadence with or without a pad. A new button pad takes
    // over; a known instance is not opened again.
    if now >= pad.next_scan_ms {
        scan(pad);
    }
    unsafe { SDL_UpdateGamepads() };
    expire_hd(pad);
    if !alive(pad) {
        return None;
    }
    let raw = pad.raw as *mut SDL_Gamepad;
    let mut down = [false; PAD_COUNT];
    for (id, button) in BUTTONS {
        down[id.index()] = unsafe { SDL_GetGamepadButton(raw, button) };
    }
    down[PadId::ZL.index()] =
        unsafe { i32::from(SDL_GetGamepadAxis(raw, SDL_GAMEPAD_AXIS_LEFT_TRIGGER)) > TRIGGER_ON };
    down[PadId::ZR.index()] =
        unsafe { i32::from(SDL_GetGamepadAxis(raw, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER)) > TRIGGER_ON };
    let left = axis_pair(raw, SDL_GAMEPAD_AXIS_LEFTX, SDL_GAMEPAD_AXIS_LEFTY);
    let right = axis_pair(raw, SDL_GAMEPAD_AXIS_RIGHTX, SDL_GAMEPAD_AXIS_RIGHTY);
    Some(Physical {
        down,
        left,
        right,
        east_a: pad.east_a,
    })
}

pub fn rumble(pad: &mut Pad, low: u16, high: u16, ms: u32) -> bool {
    if pad.mode != Mode::Gamepad || pad.raw == 0 || !pad.rumble {
        return false;
    }
    let raw = pad.raw as *mut SDL_Gamepad;
    let ok = unsafe { SDL_RumbleGamepad(raw, low, high, ms) };
    if ok {
        // This replaces an HD packet, and SDL's duration stops it.
        pad.hd_until_ms = 0;
    }
    if envset::boolean("RUMBLE_TRIGGERS") {
        unsafe { SDL_RumbleGamepadTriggers(raw, high, high, ms) };
    }
    ok
}

const HD_NEUTRAL: [[f32; 4]; 2] = [[0.0, 160.0, 0.0, 320.0]; 2];

/// Both sides' bands, or a neutral packet when `ms` is 0. Other pads return false.
/// `RUMBLE_HD` selects this path. It does not cancel a packet already sent.
pub fn rumble_hd(pad: &mut Pad, sides: [[f32; 4]; 2], ms: u32) -> bool {
    if pad.mode != Mode::Gamepad || !switch_hd(pad) {
        return false;
    }
    let ok = send_hd(pad, if ms == 0 { HD_NEUTRAL } else { sides });
    if ok {
        pad.hd_until_ms = if ms == 0 {
            0
        } else {
            now_ms().saturating_add(u64::from(ms))
        };
    }
    ok
}

fn send_hd(pad: &Pad, sides: [[f32; 4]; 2]) -> bool {
    if pad.raw == 0 {
        return false;
    }
    let packet = super::switch_rumble::packet(sides);
    let raw = pad.raw as *mut SDL_Gamepad;
    unsafe { SDL_SendGamepadEffect(raw, packet.as_ptr().cast(), packet.len() as std::ffi::c_int) }
}

/// `SDL_RumbleGamepad` ends itself from `SDL_UpdateGamepads` after `duration_ms`.
/// An HD packet has no duration, so the same update sends neutral when it is due.
/// The setting is not consulted: turning it off must not strand a packet already sent.
/// A failed send leaves the deadline so the next poll tries again.
fn expire_hd(pad: &mut Pad) {
    if pad.hd_until_ms == 0 || now_ms() < pad.hd_until_ms {
        return;
    }
    if send_hd(pad, HD_NEUTRAL) {
        pad.hd_until_ms = 0;
    }
}

fn now_ms() -> u64 {
    clock::monotonic_ns() / 1_000_000
}

fn switch_hd(pad: &Pad) -> bool {
    pad.switch_pad && envset::value("RUMBLE_HD") != "off"
}

pub fn sensors(pad: &mut Pad) -> Option<([f32; 3], [f32; 3])> {
    if !alive(pad) || (pad.motion != 0 && !gamepad_connected(pad.motion)) {
        return None;
    }
    unsafe { SDL_UpdateGamepads() };
    expire_hd(pad);
    if !arm(pad) {
        pad.gyro_same_since_ns = 0;
        return None;
    }
    let raw = sensor_raw(pad);
    let mut acc = [0f32; 3];
    let mut gyro = [0f32; 3];
    let ok = unsafe {
        SDL_GetGamepadSensorData(raw, SDL_SENSOR_ACCEL, acc.as_mut_ptr(), 3)
            && SDL_GetGamepadSensorData(raw, SDL_SENSOR_GYRO, gyro.as_mut_ptr(), 3)
    };
    watch_gyro(pad, ok.then_some(gyro));
    ok.then_some((acc, gyro))
}

pub(super) fn forget_sensors(pad: &mut Pad) {
    pad.sensor_id = 0;
    pad.sensor_ok = false;
    pad.sensors_on = false;
    pad.gyro_bits = [0; 3];
    pad.gyro_same_since_ns = 0;
    pad.gyro_rearm_at_ns = 0;
}

pub fn has_motion(pad: &Pad) -> bool {
    let raw = sensor_raw(pad);
    !raw.is_null()
        && gamepad_connected(raw as usize)
        && unsafe {
            SDL_GamepadHasSensor(raw, SDL_SENSOR_GYRO)
                && SDL_GamepadHasSensor(raw, SDL_SENSOR_ACCEL)
        }
}

pub(super) fn button_connected(pad: &Pad) -> bool {
    gamepad_connected(pad.raw)
}

fn sensor_raw(pad: &Pad) -> *mut SDL_Gamepad {
    let handle = if pad.motion != 0 { pad.motion } else { pad.raw };
    handle as *mut SDL_Gamepad
}

fn alive(pad: &Pad) -> bool {
    gamepad_connected(pad.raw)
}

fn gamepad_connected(handle: usize) -> bool {
    handle != 0 && unsafe { SDL_GamepadConnected(handle as *mut SDL_Gamepad) }
}

fn axis_pair(
    raw: *mut SDL_Gamepad,
    x: sdl3_sys::gamepad::SDL_GamepadAxis,
    y: sdl3_sys::gamepad::SDL_GamepadAxis,
) -> (i32, i32) {
    let sx = i32::from(unsafe { SDL_GetGamepadAxis(raw, x) });
    let sy = -i32::from(unsafe { SDL_GetGamepadAxis(raw, y) });
    (sx, sy)
}

fn arm(pad: &mut Pad) -> bool {
    let raw = sensor_raw(pad);
    if raw.is_null() {
        return false;
    }
    let id = unsafe { SDL_GetGamepadID(raw) }.0;
    if id == pad.sensor_id && pad.sensors_on {
        return pad.sensor_ok;
    }
    if id != pad.sensor_id {
        pad.gyro_bits = [0; 3];
        pad.gyro_same_since_ns = 0;
        pad.gyro_rearm_at_ns = 0;
    }
    pad.sensor_id = id;
    pad.sensors_on = true;
    unsafe { SDL_SetEventEnabled(SDL_EVENT_GAMEPAD_SENSOR_UPDATE.0, false) };
    pad.sensor_ok = unsafe {
        SDL_GamepadHasSensor(raw, SDL_SENSOR_GYRO)
            && SDL_GamepadHasSensor(raw, SDL_SENSOR_ACCEL)
            && SDL_SetGamepadSensorEnabled(raw, SDL_SENSOR_GYRO, true)
            && SDL_SetGamepadSensorEnabled(raw, SDL_SENSOR_ACCEL, true)
    };
    if pad.sensor_ok {
        let gyro = unsafe { SDL_GetGamepadSensorDataRate(raw, SDL_SENSOR_GYRO) };
        let acc = unsafe { SDL_GetGamepadSensorDataRate(raw, SDL_SENSOR_ACCEL) };
        eprintln!("input: motion sensors on (gyro {gyro:.0} Hz, accelerometer {acc:.0} Hz)");
    } else {
        eprintln!(
            "input: gamepad has no gyro and accelerometer: the six-axis sensor reads a controller at rest"
        );
    }
    pad.sensor_ok
}

/// Steam can leave a controller's motion sensors off after the window loses
/// focus, while SDL still has them enabled. A live gyroscope does not repeat
/// the same bits for long. Turn both sensors off so the next sample enables
/// them again.
fn watch_gyro(pad: &mut Pad, gyro: Option<[f32; 3]>) {
    if !envset::boolean("MOTION") {
        pad.gyro_same_since_ns = 0;
        return;
    }
    let Some(gyro) = gyro else {
        pad.gyro_same_since_ns = 0;
        return;
    };
    let bits = gyro.map(f32::to_bits);
    if bits != pad.gyro_bits {
        pad.gyro_bits = bits;
        pad.gyro_same_since_ns = 0;
        return;
    }
    let now = clock::monotonic_ns();
    if pad.gyro_same_since_ns == 0 {
        pad.gyro_same_since_ns = now;
        return;
    }
    if now.saturating_sub(pad.gyro_same_since_ns) > GYRO_STILL_NS && now >= pad.gyro_rearm_at_ns {
        release_sensors(pad, now);
    }
}

fn release_sensors(pad: &mut Pad, now: u64) {
    let raw = sensor_raw(pad);
    if raw.is_null() {
        return;
    }
    unsafe {
        SDL_SetGamepadSensorEnabled(raw, SDL_SENSOR_ACCEL, false);
        SDL_SetGamepadSensorEnabled(raw, SDL_SENSOR_GYRO, false);
    }
    pad.sensors_on = false;
    pad.sensor_ok = false;
    pad.gyro_same_since_ns = 0;
    pad.gyro_rearm_at_ns = now.saturating_add(GYRO_REARM_GAP_NS);
    let name = super::log::c_string(unsafe { SDL_GetGamepadName(raw) });
    let shown = if name.is_empty() {
        "gamepad"
    } else {
        name.as_str()
    };
    eprintln!(
        "input: \"{shown}\": its gyroscope stopped changing: motion sensors turned off and on again"
    );
}

const BUTTONS: [(PadId, sdl3_sys::gamepad::SDL_GamepadButton); 18] = [
    (PadId::SOUTH, SDL_GAMEPAD_BUTTON_SOUTH),
    (PadId::EAST, SDL_GAMEPAD_BUTTON_EAST),
    (PadId::WEST, SDL_GAMEPAD_BUTTON_WEST),
    (PadId::NORTH, SDL_GAMEPAD_BUTTON_NORTH),
    (PadId::LSTICK, SDL_GAMEPAD_BUTTON_LEFT_STICK),
    (PadId::RSTICK, SDL_GAMEPAD_BUTTON_RIGHT_STICK),
    (PadId::L, SDL_GAMEPAD_BUTTON_LEFT_SHOULDER),
    (PadId::R, SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER),
    (PadId::START, SDL_GAMEPAD_BUTTON_START),
    (PadId::BACK, SDL_GAMEPAD_BUTTON_BACK),
    (PadId::DPAD_LEFT, SDL_GAMEPAD_BUTTON_DPAD_LEFT),
    (PadId::DPAD_UP, SDL_GAMEPAD_BUTTON_DPAD_UP),
    (PadId::DPAD_RIGHT, SDL_GAMEPAD_BUTTON_DPAD_RIGHT),
    (PadId::DPAD_DOWN, SDL_GAMEPAD_BUTTON_DPAD_DOWN),
    (PadId::LPADDLE1, SDL_GAMEPAD_BUTTON_LEFT_PADDLE1),
    (PadId::RPADDLE1, SDL_GAMEPAD_BUTTON_RIGHT_PADDLE1),
    (PadId::LPADDLE2, SDL_GAMEPAD_BUTTON_LEFT_PADDLE2),
    (PadId::RPADDLE2, SDL_GAMEPAD_BUTTON_RIGHT_PADDLE2),
];
