//! Open the button pad, and a Valve controller only for its gyro.
//!
//! A newly listed button pad takes over. The open one stays until then, and a
//! failed open of the arrival does not drop it. Valve pads beside Steam Input
//! are not button pads: their buttons already arrive through that pad.

use sdl3_sys::gamepad::{
    SDL_CloseGamepad, SDL_GAMEPAD_BUTTON_EAST, SDL_GAMEPAD_BUTTON_LABEL_A,
    SDL_GAMEPAD_BUTTON_LABEL_B, SDL_GAMEPAD_BUTTON_LABEL_CIRCLE, SDL_GAMEPAD_BUTTON_LABEL_CROSS,
    SDL_GAMEPAD_BUTTON_LABEL_SQUARE, SDL_GAMEPAD_BUTTON_LABEL_TRIANGLE, SDL_GAMEPAD_BUTTON_LABEL_X,
    SDL_GAMEPAD_BUTTON_LABEL_Y, SDL_GAMEPAD_BUTTON_NORTH, SDL_GAMEPAD_BUTTON_SOUTH,
    SDL_GAMEPAD_BUTTON_WEST, SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT,
    SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR, SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT,
    SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO, SDL_Gamepad, SDL_GamepadConnected, SDL_GamepadHasSensor,
    SDL_GetGamepadButtonLabel, SDL_GetGamepadID, SDL_GetGamepadName, SDL_GetGamepadProperties,
    SDL_GetGamepadType, SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN, SDL_RumbleGamepad,
    SDL_RumbleGamepadTriggers,
};
use sdl3_sys::init::{SDL_INIT_GAMEPAD, SDL_Init};
use sdl3_sys::properties::SDL_GetBooleanProperty;
use sdl3_sys::sensor::{SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO};

use super::log::{c_string, sdl_error};
use super::pad::{Mode, Pad};
use super::pad_devices;
use super::pad_read;
use super::steam_pads;
use super::virtual_pad::attach_test_pad;
use crate::clock;
use crate::envset;
use crate::map::PadFaceLabel;
use crate::motion::MotionFusion;

const RESCAN_MS: u64 = 1000;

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
    let now = clock::monotonic_ns() / 1_000_000;
    pad.next_scan_ms = now + RESCAN_MS;
    let Some(list) = pad_devices::snapshot(&mut pad.devices, pad.raw, pad.motion) else {
        if connected_id(pad) == 0 && pad.raw != 0 {
            replace(pad, 0, false);
        }
        return;
    };
    let current = connected_id(pad);
    let preferred = envset::value("PAD_DEVICE");
    let selectable: Vec<Identity> = list
        .iter()
        .filter(|device| !device.motion_only)
        .map(|device| Identity {
            id: device.id,
            key: device.key.clone(),
        })
        .collect();
    let wanted = pad.selection.choose(&selectable, &preferred, current);
    if current != 0 && current == wanted {
        remember_steam(pad, &list, current);
        attach_motion(pad, &list);
        return;
    }
    let mut next = pad_devices::open_id(&mut pad.devices, wanted);
    if next == 0 && current != 0 {
        // A failed arrival must not discard a pad that still works.
        return;
    }
    if next == 0 {
        for device in &selectable {
            if device.id == wanted {
                continue;
            }
            next = pad_devices::open_id(&mut pad.devices, device.id);
            if next != 0 {
                break;
            }
        }
    }
    replace(pad, next, current != 0);
    if pad.raw == 0 {
        return;
    }
    remember_steam(pad, &list, id_of(pad.raw));
    attach_motion(pad, &list);
    describe(pad);
}

fn connected_id(pad: &Pad) -> u32 {
    if pad_read::button_connected(pad) {
        id_of(pad.raw)
    } else {
        0
    }
}

fn connected(raw: usize) -> bool {
    raw != 0 && unsafe { SDL_GamepadConnected(raw as *mut SDL_Gamepad) }
}

fn id_of(raw: usize) -> u32 {
    if raw == 0 {
        0
    } else {
        unsafe { SDL_GetGamepadID(raw as *mut SDL_Gamepad) }.0
    }
}

fn remember_steam(pad: &mut Pad, list: &[pad_devices::Listed], id: u32) {
    pad.steam = list
        .iter()
        .find(|device| device.id == id)
        .map(|device| device.steam)
        .unwrap_or(0);
}

fn replace(pad: &mut Pad, next: usize, was_connected: bool) {
    let had = pad.raw != 0;
    if had && pad.rumble {
        let raw = pad.raw as *mut SDL_Gamepad;
        unsafe {
            SDL_RumbleGamepad(raw, 0, 0, 0);
            SDL_RumbleGamepadTriggers(raw, 0, 0, 0);
        }
    }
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
    pad.switch_pad = false;
    pad.hd_until_ms = 0;
    pad.east_a = false;
    pad.labels = [PadFaceLabel::None; 4];
    pad.motion_note = false;
    pad_read::forget_sensors(pad);
    if had {
        eprintln!(
            "{}",
            if was_connected {
                "input: gamepad released for selection change"
            } else {
                "input: gamepad disconnected"
            }
        );
        MotionFusion::gamepad().restart();
    }
    pad.raw = next;
}

fn attach_motion(pad: &mut Pad, list: &[pad_devices::Listed]) {
    let button = list.iter().find(|device| device.id == id_of(pad.raw));
    let needs_valve = button.is_some_and(|device| device.steam != 0 && !device.sensors);
    if !needs_valve {
        close_motion(pad);
        return;
    }
    let Some(motion) = list
        .iter()
        .find(|device| device.motion_only && device.sensors)
    else {
        close_motion(pad);
        if !pad.motion_note && list.iter().any(|device| device.motion_only) {
            pad.motion_note = true;
            let silent = list.iter().find(|device| device.motion_only);
            if let Some(silent) = silent {
                eprintln!(
                    "input: \"{}\": no motion sensors through SDL, so motion controls can't read it; its buttons come through Steam Input's pad",
                    pad_devices::name(silent.id)
                );
            }
        }
        return;
    };
    if pad.motion != 0 && id_of(pad.motion) == motion.id && connected(pad.motion) {
        return;
    }
    close_motion(pad);
    pad.motion = pad_devices::open_id(&mut pad.devices, motion.id);
    if pad.motion != 0 {
        eprintln!(
            "input: \"{}\": motion only, its buttons come through Steam Input's pad",
            pad_devices::name(motion.id)
        );
    }
}

fn close_motion(pad: &mut Pad) {
    if pad.motion != 0 {
        unsafe { SDL_CloseGamepad(pad.motion as *mut SDL_Gamepad) };
        pad.motion = 0;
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
    let kind = unsafe { SDL_GetGamepadType(raw) };
    pad.switch_pad = kind == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO
        || kind == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT
        || kind == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT
        || kind == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR;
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
        if pad.switch_pad && envset::value("RUMBLE_HD") != "off" {
            "HD rumble"
        } else if pad.rumble {
            "rumble"
        } else {
            "no rumble"
        },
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

struct Identity {
    id: u32,
    key: String,
}

/// The first list is a baseline, not a batch of arrivals. A later id takes
/// over. The open pad stays while it is still there and nothing new arrived.
/// `TOTK_PAD_DEVICE` applies at startup and again whenever that string changes.
pub(super) struct Selection {
    seen: Vec<u32>,
    pending: u32,
    initialized: bool,
    preferred: String,
}

impl Selection {
    pub(super) fn new() -> Self {
        Self {
            seen: Vec::new(),
            pending: 0,
            initialized: false,
            preferred: String::new(),
        }
    }

    /// `current` is 0 when no button pad is connected.
    fn choose(&mut self, devices: &[Identity], preferred: &str, current: u32) -> u32 {
        let wanted = if !self.initialized || preferred != self.preferred {
            self.baseline(devices, preferred, current)
        } else {
            self.follow(devices, current)
        };
        self.seen.clear();
        self.seen.extend(devices.iter().map(|device| device.id));
        self.initialized = true;
        wanted
    }

    fn baseline(&mut self, devices: &[Identity], preferred: &str, current: u32) -> u32 {
        let mut wanted = devices
            .iter()
            .find(|device| device.key == preferred)
            .map(|device| device.id)
            .unwrap_or(0);
        if wanted == 0 {
            wanted = devices.first().map(|device| device.id).unwrap_or(0);
        }
        self.pending = if wanted != current { wanted } else { 0 };
        self.preferred = preferred.to_string();
        wanted
    }

    fn follow(&mut self, devices: &[Identity], current: u32) -> u32 {
        if self.pending == current || !devices.iter().any(|device| device.id == self.pending) {
            self.pending = 0;
        }
        for device in devices {
            if !self.seen.contains(&device.id) {
                // Several arrivals in one poll: the last enumerated one wins.
                self.pending = device.id;
            }
        }
        if self.pending != 0 {
            return self.pending;
        }
        if devices.iter().any(|device| device.id == current) {
            return current;
        }
        devices.first().map(|device| device.id).unwrap_or(0)
    }
}
