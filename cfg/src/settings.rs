//! `TOTK_*` environment variables and `totk.ini`.
//!
//! The environment wins over the file. A `DKB_` alias wins over the same `TOTK_`
//! name. The device profile sits below both and above the menu default. An empty
//! value counts as unset. [`Settings::load`] replaces the table; nothing else
//! should call [`Settings::get`] while it runs.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::Result;
use crate::file_io::ini_beside_exe;

pub use crate::ini::MAX_ENTRIES;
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
    /// Load one explicitly owned profile file. Unlike `init`, this never looks
    /// beside the executable or silently ignores an unreadable existing file.
    pub fn at_path(path: &std::path::Path) -> Result<Self> {
        let mut settings = Self {
            inner: Inner::process(),
        };
        settings.inner.lock().ini_path = Some(path.to_path_buf());
        match std::fs::metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(settings),
            Err(_) => return Err(crate::Error::LoadFailed),
            Ok(meta) if !meta.is_file() => return Err(crate::Error::LoadFailed),
            Ok(meta) if meta.len() == 0 => return Ok(settings),
            Ok(_) => {}
        }
        if !settings.load(path)? {
            return Err(crate::Error::LoadFailed);
        }
        Ok(settings)
    }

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

pub(crate) struct Slot {
    pub key: String,
    pub value: Option<String>,
    pub dirty: bool,
    pub removed: bool,
}

pub(crate) struct Table {
    pub slots: Vec<Slot>,
    pub profile: Option<DeviceProfile>,
    pub ini_path: Option<PathBuf>,
}

// Readers can check the generation without taking the table lock.
pub(crate) struct Inner {
    table: Mutex<Table>,
    version: AtomicU32,
    save_ok: AtomicBool,
    oot: AtomicBool,
}

impl Inner {
    pub(crate) fn process() -> Arc<Self> {
        Arc::new(Self {
            table: Mutex::new(Table {
                slots: Vec::new(),
                profile: None,
                ini_path: None,
            }),
            version: AtomicU32::new(0),
            save_ok: AtomicBool::new(true),
            oot: AtomicBool::new(false),
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Table> {
        self.table
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn getenv(&self, name: &str) -> Option<String> {
        std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
    }

    pub(crate) fn version(&self) -> u32 {
        self.version.load(Ordering::Acquire)
    }

    pub(crate) fn bump(&self) {
        self.version.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn save_ok(&self) -> bool {
        self.save_ok.load(Ordering::Acquire)
    }

    pub(crate) fn set_save_ok(&self, ok: bool) {
        self.save_ok.store(ok, Ordering::Release);
    }

    pub(crate) fn note_oot(&self) {
        self.oot.store(true, Ordering::Release);
    }

    pub(crate) fn oot(&self) -> bool {
        self.oot.load(Ordering::Acquire)
    }
}
