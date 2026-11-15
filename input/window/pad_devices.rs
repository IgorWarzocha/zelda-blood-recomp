//! Identities of the gamepads SDL currently lists.
//!
//! A known instance is not opened again. Opening an idle controller can stall
//! the poll on a USB handshake. A failed open stays failed until that instance
//! leaves the list.

use std::ffi::c_char;

use sdl3_sys::gamepad::{
    SDL_CloseGamepad, SDL_Gamepad, SDL_GamepadHasSensor, SDL_GetGamepadGUIDForID, SDL_GetGamepadID,
    SDL_GetGamepadNameForID, SDL_GetGamepadSerial, SDL_GetGamepadSteamHandle, SDL_GetGamepadVendor,
    SDL_GetGamepads, SDL_OpenGamepad,
};
use sdl3_sys::guid::SDL_GUIDToString;
use sdl3_sys::joystick::SDL_JoystickID;
use sdl3_sys::sensor::{SDL_SENSOR_ACCEL, SDL_SENSOR_GYRO};
use sdl3_sys::stdinc::SDL_free;

use super::log::c_string;
use super::steam_pads;

const FNV_OFFSET: u64 = 0xcbf29ce484222325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;

pub(super) struct Cached {
    id: u32,
    key: String,
    open_failed: bool,
    vendor: u16,
    steam: u64,
    sensors: bool,
    known: bool,
}

pub(super) struct Listed {
    pub id: u32,
    pub key: String,
    pub motion_only: bool,
    pub steam: u64,
    pub sensors: bool,
}

struct Draft {
    id: u32,
    key: String,
    open_failed: bool,
    vendor: u16,
    steam: u64,
    sensors: bool,
    known: bool,
}

/// `None` when SDL returns no list. An empty list clears the cache. A failure
/// leaves the cache, so the caller can keep a pad that is still connected.
pub(super) fn snapshot(
    cache: &mut Vec<Cached>,
    live_button: usize,
    live_motion: usize,
) -> Option<Vec<Listed>> {
    let mut count = -1;
    let ids = unsafe { SDL_GetGamepads(&mut count) };
    if ids.is_null() || count <= 0 {
        if count == 0 {
            cache.clear();
        }
        if !ids.is_null() {
            unsafe { SDL_free(ids.cast::<std::ffi::c_void>()) };
        }
        return None;
    }
    let raw_ids = unsafe { std::slice::from_raw_parts(ids, count as usize) };
    let mut drafts = Vec::with_capacity(raw_ids.len());
    for id in raw_ids {
        drafts.push(draft_of(*id, cache, live_button, live_motion));
    }
    unsafe { SDL_free(ids.cast::<std::ffi::c_void>()) };
    assign_ordinals(&mut drafts);
    let stand_in = drafts.iter().any(|draft| draft.known && draft.steam != 0);
    let listed = drafts
        .iter()
        .map(|draft| Listed {
            id: draft.id,
            key: draft.key.clone(),
            motion_only: draft.known
                && steam_pads::motion_only(draft.vendor, draft.steam, stand_in),
            steam: draft.steam,
            sensors: draft.sensors,
        })
        .collect();
    *cache = drafts
        .into_iter()
        .map(|draft| Cached {
            id: draft.id,
            key: draft.key,
            open_failed: draft.open_failed,
            vendor: draft.vendor,
            steam: draft.steam,
            sensors: draft.sensors,
            known: draft.known,
        })
        .collect();
    Some(listed)
}

pub(super) fn open_id(cache: &mut [Cached], id: u32) -> usize {
    if id == 0 || cache.iter().any(|item| item.id == id && item.open_failed) {
        return 0;
    }
    let raw = unsafe { SDL_OpenGamepad(SDL_JoystickID(id)) };
    if raw.is_null() {
        if let Some(item) = cache.iter_mut().find(|item| item.id == id) {
            item.open_failed = true;
        }
        return 0;
    }
    raw as usize
}

pub(super) fn name(id: u32) -> String {
    let text = c_string(unsafe { SDL_GetGamepadNameForID(SDL_JoystickID(id)) });
    if text.is_empty() {
        "gamepad".to_string()
    } else {
        text
    }
}

fn draft_of(id: SDL_JoystickID, cache: &[Cached], live_button: usize, live_motion: usize) -> Draft {
    // Hash the name before the next SDL call. The pointer is only valid until then.
    let name_hash = fnv_c(unsafe { SDL_GetGamepadNameForID(id) });
    let base = format!("{}:{:016x}", guid_text(id), name_hash);
    if let Some(hit) = cache
        .iter()
        .find(|item| item.id == id.0 && key_has_base(&item.key, &base))
    {
        return Draft {
            id: id.0,
            key: hit.key.clone(),
            open_failed: hit.open_failed,
            vendor: hit.vendor,
            steam: hit.steam,
            sensors: hit.sensors,
            known: hit.known,
        };
    }
    if let Some(raw) = live_handle(id.0, live_button, live_motion) {
        return draft_from_open(id.0, &base, raw);
    }
    let raw = unsafe { SDL_OpenGamepad(id) };
    if raw.is_null() {
        return Draft {
            id: id.0,
            key: format!("{base}:n0"),
            open_failed: true,
            vendor: 0,
            steam: 0,
            sensors: false,
            known: false,
        };
    }
    let draft = draft_from_open(id.0, &base, raw);
    unsafe { SDL_CloseGamepad(raw) };
    draft
}

fn draft_from_open(id: u32, base: &str, raw: *mut SDL_Gamepad) -> Draft {
    let serial = unsafe { SDL_GetGamepadSerial(raw) };
    let key = match hash_if_present(serial) {
        Some(hash) => format!("{base}:s{hash:016x}"),
        None => format!("{base}:n0"),
    };
    Draft {
        id,
        key,
        open_failed: false,
        vendor: unsafe { SDL_GetGamepadVendor(raw) },
        steam: unsafe { SDL_GetGamepadSteamHandle(raw) },
        sensors: unsafe {
            SDL_GamepadHasSensor(raw, SDL_SENSOR_GYRO)
                && SDL_GamepadHasSensor(raw, SDL_SENSOR_ACCEL)
        },
        known: true,
    }
}

fn live_handle(id: u32, button: usize, motion: usize) -> Option<*mut SDL_Gamepad> {
    [button, motion].into_iter().find_map(|raw| {
        if raw != 0 && unsafe { SDL_GetGamepadID(raw as *mut SDL_Gamepad) }.0 == id {
            Some(raw as *mut SDL_Gamepad)
        } else {
            None
        }
    })
}

fn assign_ordinals(rows: &mut [Draft]) {
    for index in 0..rows.len() {
        let Some((stem, ordinal)) = provisional_ordinal(&rows[index].key) else {
            continue;
        };
        if ordinal != 0 {
            continue;
        }
        let mut next = 0u32;
        let assigned = loop {
            next += 1;
            let candidate = format!("{stem}:n{next}");
            if rows.iter().all(|row| row.key != candidate) {
                break candidate;
            }
        };
        rows[index].key = assigned;
    }
}

fn provisional_ordinal(key: &str) -> Option<(String, u32)> {
    let split = key.rfind(':')?;
    let number = key[split + 1..].strip_prefix('n')?;
    Some((key[..split].to_string(), number.parse().unwrap_or(0)))
}

fn key_has_base(key: &str, base: &str) -> bool {
    key.strip_prefix(base)
        .is_some_and(|rest| rest.starts_with(':'))
}

fn guid_text(id: SDL_JoystickID) -> String {
    let mut buf = [0u8; 33];
    unsafe {
        SDL_GUIDToString(
            SDL_GetGamepadGUIDForID(id),
            buf.as_mut_ptr().cast(),
            buf.len() as i32,
        );
    }
    let end = buf.iter().position(|byte| *byte == 0).unwrap_or(32);
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn hash_if_present(ptr: *const c_char) -> Option<u64> {
    if ptr.is_null() || unsafe { *ptr } == 0 {
        None
    } else {
        Some(fnv_c(ptr))
    }
}

fn fnv_c(ptr: *const c_char) -> u64 {
    let mut hash = FNV_OFFSET;
    if ptr.is_null() {
        return hash;
    }
    unsafe {
        let mut cursor = ptr;
        while *cursor != 0 {
            hash ^= u64::from(*cursor as u8);
            hash = hash.wrapping_mul(FNV_PRIME);
            cursor = cursor.add(1);
        }
    }
    hash
}
