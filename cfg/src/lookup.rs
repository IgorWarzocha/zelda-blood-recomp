//! `cfg_get` and the typed menu reads.
//!
//! Order is the environment, then the file, then the Deck row, then unset.
//! `value` uses the menu default when that result is missing or empty. A set
//! number that does not consume the whole string uses the default's prefix.

use crate::error::{Error, Result};
use crate::keys::norm_key;
use crate::known::KNOWN;
use crate::menu::{self, SettingMeta};
use crate::profile::DeviceProfile;
use crate::sections::{self, Section};
use crate::settings::{ActiveSetting, DECK_DEFAULTS, Settings};
use crate::state::Inner;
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
