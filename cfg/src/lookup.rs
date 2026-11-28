//! `cfg_get` and the typed menu reads.
//!
//! Order is the environment, then the file, then the Deck row, then unset.
//! `value` uses the menu default when that result is missing or empty. A set
//! number that does not consume the whole string uses the default's prefix.

use crate::error::{Error, Result};
use crate::menu::{self, SettingMeta};
use crate::profile::DeviceProfile;
use crate::sections::{self, Section};
use crate::settings::{ActiveSetting, DECK_DEFAULTS, Inner, Settings};
use crate::text::{parse_f64_full, parse_i32_full, strtod_prefix};

pub(crate) fn get_name(inner: &Inner, name: &str) -> Option<String> {
    if let Some(value) = inner.raw_get(name) {
        return Some(value);
    }
    let Some(suffix) = name.strip_prefix("TOTK_") else {
        return None;
    };
    if inner.device_profile() != DeviceProfile::Deck {
        return None;
    }
    if suffix.eq_ignore_ascii_case("OUTPUT_RES") && inner.oot() {
        return Some("game".to_string());
    }
    DECK_DEFAULTS
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(suffix))
        .map(|(_, value)| (*value).to_string())
}

impl Settings {
    pub fn get(&self, name: &str) -> Result<Option<String>> {
        Ok(get_name(&self.inner, name))
    }

    pub fn from_env(&self, name: &str) -> Result<bool> {
        Ok(self.inner.env_of(name).is_some())
    }

    pub fn is_set(&self, name: &str) -> Result<bool> {
        Ok(self.inner.raw_get(name).is_some())
    }

    pub fn meta(&self, key: &str) -> Result<Option<&'static SettingMeta>> {
        Ok(menu::by_key(&norm_key(key)))
    }

    pub fn meta_at(&self, index: usize) -> Result<Option<&'static SettingMeta>> {
        Ok(menu::at(index))
    }

    pub fn ini_section(&self, key: &str) -> Result<Option<Section>> {
        Ok(sections::section_of(&norm_key(key)))
    }

    pub fn value(&self, name: &str) -> Result<String> {
        if norm_key(name) == "FSR411_PRESET" {
            return Ok(crate::FsrPreset::from_settings(self)?.name().into());
        }
        if let Some(value) = get_name(&self.inner, name) {
            if !value.is_empty() {
                return Ok(value);
            }
        }
        self.meta(name)?
            .map(|meta| meta.default_value.to_string())
            .ok_or(Error::NoMenuRow)
    }

    pub fn int(&self, name: &str) -> Result<i32> {
        let value = self.value(name)?;
        if let Some(number) = parse_i32_full(&value) {
            return Ok(number);
        }
        Ok(strtod_prefix(self.default_text(name)?) as i32)
    }

    pub fn double(&self, name: &str) -> Result<f64> {
        let value = self.value(name)?;
        if let Some(number) = parse_f64_full(&value) {
            return Ok(number);
        }
        Ok(strtod_prefix(self.default_text(name)?))
    }

    pub fn boolean(&self, name: &str) -> Result<bool> {
        Ok(self.value(name)? != "0")
    }

    pub fn each_active(&self, visit: &mut dyn FnMut(ActiveSetting<'_>)) -> Result<()> {
        let rows: Vec<(String, String)> = self
            .inner
            .lock()
            .slots
            .iter()
            .filter_map(|slot| slot.value.clone().map(|value| (slot.key.clone(), value)))
            .collect();
        for (key, value) in &rows {
            visit(ActiveSetting {
                key,
                value,
                from_env: false,
            });
        }
        let env_rows: Vec<(String, String)> = KNOWN
            .iter()
            .filter_map(|key| {
                self.inner
                    .env_of(&format!("TOTK_{key}"))
                    .map(|value| ((*key).to_string(), value))
            })
            .collect();
        for (key, value) in &env_rows {
            visit(ActiveSetting {
                key,
                value,
                from_env: true,
            });
        }
        Ok(())
    }

    fn default_text(&self, name: &str) -> Result<&'static str> {
        self.meta(name)?
            .map(|meta| meta.default_value)
            .ok_or(Error::NoMenuRow)
    }
}

pub(crate) fn norm_key(raw: &str) -> String {
    let truncated: String = raw.chars().take(63).collect();
    let upper = truncated.to_ascii_uppercase();
    upper.strip_prefix("TOTK_").unwrap_or(&upper).to_string()
}

pub(crate) fn prefixed(key: &str) -> String {
    let mut name = String::from("TOTK_");
    for ch in key.chars().take(74) {
        name.push(ch);
    }
    name
}

fn dkb_name(name: &str) -> Option<String> {
    let suffix = name.strip_prefix("TOTK_")?;
    if name.len() >= 95 {
        return None;
    }
    Some(format!("DKB_{suffix}"))
}

impl Inner {
    pub(crate) fn env_of(&self, name: &str) -> Option<String> {
        if let Some(alias) = dkb_name(name) {
            if let Some(value) = self.getenv(&alias) {
                return Some(value);
            }
        }
        self.getenv(name)
    }

    pub(crate) fn raw_get(&self, name: &str) -> Option<String> {
        if let Some(value) = self.env_of(name) {
            return Some(value);
        }
        let suffix = name.strip_prefix("TOTK_")?;
        let table = self.lock();
        table
            .slots
            .iter()
            .find(|slot| slot.key.eq_ignore_ascii_case(suffix))
            .and_then(|slot| slot.value.clone())
    }
}

// Names included when reporting environment overrides.
// Unknown INI rows are preserved independently of this list.
pub(crate) static KNOWN: &[&str] = &[
    "ASPECT",
    "ASSUME_FOCUS",
    "AUDIO",
    "AUDIO_OFF",
    "AUDIO_PREFILL_MS",
    "BACKGROUND_WINDOW",
    "BIND_A",
    "BIND_B",
    "BIND_DOWN",
    "BIND_L",
    "BIND_LCLICK",
    "BIND_LEFT",
    "BIND_LSTICK_DOWN",
    "BIND_LSTICK_LEFT",
    "BIND_LSTICK_RIGHT",
    "BIND_LSTICK_UP",
    "BIND_MINUS",
    "BIND_PLUS",
    "BIND_R",
    "BIND_RCLICK",
    "BIND_RIGHT",
    "BIND_RSTICK_DOWN",
    "BIND_RSTICK_LEFT",
    "BIND_RSTICK_RIGHT",
    "BIND_RSTICK_UP",
    "BIND_UP",
    "BIND_X",
    "BIND_Y",
    "BIND_ZL",
    "BIND_ZR",
    "DEVICE_PROFILE",
    "FOV",
    "FPS60",
    "FPS_LIMIT",
    "FSR411",
    "FSR411_ASSETS",
    "FSR411_PRESET",
    "FULLSCREEN",
    "GPU",
    "INPUT",
    "INPUT_RECORD",
    "INPUT_SCRIPT",
    "LANG",
    "LOCALE",
    "MOTION",
    "MOUSE_SENS",
    "OPERATION_MODE",
    "OUTPUT_RES",
    "PAD_DEVICE",
    "PAD_LAYOUT",
    "PERF_OVERLAY",
    "RENDER_SCALE",
    "ROMFS",
    "RUMBLE",
    "RUMBLE_CURVE",
    "RUMBLE_HD",
    "RUMBLE_STRENGTH",
    "RUMBLE_TRIGGERS",
    "SHARED_FONTS",
    "SHARPNESS",
    "STICK_DEADZONE",
    "SWKBD_TEST",
    "TEST_PAD",
    "UPSCALER",
    "VK_PRESENT",
    "VOLUME",
    "WINDOW_SIZE",
];
