//! Settings this crate reads for itself.
//!
//! `DKB_` wins over `TOTK_`. An in-memory overlay wins over both, so F11 can
//! change fullscreen for this process. `totk.ini` stays with the settings
//! crate; a key that exists only there is not visible here. Unset keys use the
//! same defaults as the C settings table. On a Steam Deck (`SteamDeck=1`, or
//! `TOTK_DEVICE_PROFILE=deck`) fullscreen and the window size use the Deck row
//! when the player has not set them.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

fn overlay() -> &'static Mutex<HashMap<String, String>> {
    static OVERLAY: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    OVERLAY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn with_overlay<T>(f: impl FnOnce(&mut HashMap<String, String>) -> T) -> T {
    let mut guard = overlay().lock().unwrap_or_else(|err| err.into_inner());
    f(&mut guard)
}

fn bare(name: &str) -> String {
    name.strip_prefix("TOTK_")
        .or_else(|| name.strip_prefix("DKB_"))
        .unwrap_or(name)
        .to_ascii_uppercase()
}

fn env_value(key: &str) -> Option<String> {
    std::env::var(format!("DKB_{key}"))
        .ok()
        .filter(|value| !value.is_empty())
        .or_else(|| {
            std::env::var(format!("TOTK_{key}"))
                .ok()
                .filter(|value| !value.is_empty())
        })
}

fn on_deck() -> bool {
    match env_value("DEVICE_PROFILE").as_deref() {
        Some("deck") => true,
        Some("auto") | None => std::env::var("SteamDeck").ok().as_deref() == Some("1"),
        Some(_) => false,
    }
}

fn deck_default(key: &str) -> Option<String> {
    if !on_deck() {
        return None;
    }
    match key {
        "FULLSCREEN" => Some("1".to_string()),
        "WINDOW_SIZE" => Some("1280x800".to_string()),
        _ => None,
    }
}

/// Player value: overlay, then environment, then a Deck row. `None` when unset.
pub fn get(name: &str) -> Option<String> {
    let key = bare(name);
    if let Some(value) = with_overlay(|map| map.get(&key).cloned()) {
        if !value.is_empty() {
            return Some(value);
        }
    }
    env_value(&key).or_else(|| deck_default(&key))
}

/// [`get`], or the C table default.
pub fn value(name: &str) -> String {
    if let Some(value) = get(name) {
        return value;
    }
    match bare(name).as_str() {
        "FULLSCREEN" => "0",
        "ASSUME_FOCUS" => "1",
        "WINDOW_SIZE" => "1920x1080",
        "MOTION" => "1",
        "RUMBLE_HD" => "auto",
        "RUMBLE_TRIGGERS" => "0",
        "PAD_DEVICE" => "auto",
        "PAD_LAYOUT" => "auto",
        "STICK_DEADZONE" => "8",
        "MOUSE_SENS" => "1",
        _ => "",
    }
    .to_string()
}

pub fn set(name: &str, text: &str) {
    with_overlay(|map| {
        map.insert(bare(name), text.to_string());
    });
}

/// `"0"` is false. Anything else, including an unset default that is not `"0"`, is true.
pub fn boolean(name: &str) -> bool {
    value(name) != "0"
}

pub fn number(name: &str) -> f64 {
    let text = value(name);
    let fallback = match bare(name).as_str() {
        "STICK_DEADZONE" => 8.0,
        "MOUSE_SENS" => 1.0,
        _ => 0.0,
    };
    match text.parse::<f64>() {
        Ok(parsed) if parsed.is_finite() => parsed,
        _ => fallback,
    }
}

/// `TOTK_MOUSE_SENS`, clamped to `0..=10`.
pub fn mouse_sens() -> f32 {
    number("MOUSE_SENS").clamp(0.0, 10.0) as f32
}

/// `TOTK_STICK_DEADZONE` as a fraction of full deflection, `0..=0.5`.
pub fn stick_deadzone() -> f32 {
    (number("STICK_DEADZONE").clamp(0.0, 50.0) / 100.0) as f32
}

/// `TOTK_WINDOW_SIZE` in pixels. Unparsable or out of range uses 1920×1080.
pub fn window_size() -> (i32, i32) {
    parse_window_size(&value("WINDOW_SIZE")).unwrap_or((1920, 1080))
}

fn parse_window_size(text: &str) -> Option<(i32, i32)> {
    let (width, height) = text.split_once('x')?;
    let width: i32 = width.parse().ok()?;
    let height: i32 = height.parse().ok()?;
    if (640..=7680).contains(&width) && (360..=4320).contains(&height) {
        Some((width, height))
    } else {
        None
    }
}

pub fn input_disabled() -> bool {
    get("INPUT").as_deref() == Some("none")
}
