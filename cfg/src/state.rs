//! The entry table, the generation counter, and where values come from.
//!
//! `get` borrows the table. `set`, `reset`, and `save` take the mutex, matching
//! the C lock around those three. The generation is a separate counter so a
//! reader can notice a change with one load.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::profile::DeviceProfile;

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

pub(crate) enum EnvSource {
    Process,
    Overlay(HashMap<String, String>),
}

pub(crate) struct Inner {
    table: Mutex<Table>,
    version: AtomicU32,
    save_ok: AtomicBool,
    oot: AtomicBool,
    env: EnvSource,
}

impl Inner {
    pub(crate) fn process() -> Arc<Self> {
        Self::with_env(EnvSource::Process)
    }

    pub(crate) fn with_env(env: EnvSource) -> Arc<Self> {
        Arc::new(Self {
            table: Mutex::new(Table {
                slots: Vec::new(),
                profile: None,
                ini_path: None,
            }),
            version: AtomicU32::new(0),
            save_ok: AtomicBool::new(true),
            oot: AtomicBool::new(false),
            env,
        })
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Table> {
        self.table
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    pub(crate) fn getenv(&self, name: &str) -> Option<String> {
        match &self.env {
            EnvSource::Process => {
                std::env::var_os(name).map(|value| value.to_string_lossy().into_owned())
            }
            EnvSource::Overlay(map) => map.get(name).cloned(),
        }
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
