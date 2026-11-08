//! `TOTK_*` environment variables and `totk.ini`.
//!
//! The environment wins over the file. A `DKB_` alias wins over the same `TOTK_`
//! name. The device profile sits below both and above the menu default. An empty
//! value counts as unset. [`Settings::load`] replaces the table; nothing else
//! should call [`Settings::get`] while it runs.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::Result;
use crate::file_io::ini_beside_exe;
use crate::state::{EnvSource, Inner};

pub use crate::ini_parse::MAX_ENTRIES;
pub use crate::menu::{Apply, SettingMeta};
pub use crate::profile::DeviceProfile;
pub use crate::sections::Section;

pub const ENV_PREFIX: &str = "TOTK_";
pub const ENV_ALIAS_PREFIX: &str = "DKB_";

/// Deck defaults, below the environment and `totk.ini` and above the menu table.
///
/// Resetting a key on Deck returns to this row. OoT does not take the Deck
/// `OUTPUT_RES`; `game` stays unless the player set it.
pub const DECK_DEFAULTS: &[(&str, &str)] = &[
    ("FULLSCREEN", "1"),
    ("WINDOW_SIZE", "1280x800"),
    ("OUTPUT_RES", "1280x800"),
    ("RENDER_SCALE", "game"),
    ("VK_PRESENT", "fifo"),
    ("FPS_LIMIT", "40"),
];

/// In-memory row. The key is upper case and has no prefix.
///
/// The C runtime keeps a replaced string because `cfg_get` returned a pointer.
/// These calls return an owned [`String`]. A set after a reset replaces the line
/// instead of deleting it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SettingEntry {
    Clean { key: String, value: String },
    Dirty { key: String, value: String },
    Removed { key: String },
}

/// One setting for a bug report (`cfg_each_active`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActiveSetting<'a> {
    pub key: &'a str,
    pub value: &'a str,
    pub from_env: bool,
}

/// Loaded settings. One value owns the entry table, the version, and the last save.
pub struct Settings {
    pub(crate) inner: Arc<Inner>,
}

impl Settings {
    pub fn init() -> Result<Self> {
        let mut settings = Self {
            inner: Inner::process(),
        };
        if let Some(path) = ini_beside_exe() {
            settings.inner.lock().ini_path = Some(path.clone());
            let _ = settings.load(&path);
        }
        Ok(settings)
    }

    #[cfg(test)]
    pub(crate) fn with_env(pairs: &[(&str, &str)]) -> Self {
        let env = EnvSource::Overlay(
            pairs
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect::<HashMap<_, _>>(),
        );
        Self {
            inner: Inner::with_env(env),
        }
    }

    pub fn version(&self) -> Result<u32> {
        Ok(self.inner.version())
    }

    pub fn device_profile(&self) -> Result<DeviceProfile> {
        Ok(self.inner.device_profile())
    }

    pub fn last_save_ok(&self) -> Result<bool> {
        Ok(self.inner.save_ok())
    }

    pub(crate) fn note_oot(&self) {
        self.inner.note_oot();
    }
}
