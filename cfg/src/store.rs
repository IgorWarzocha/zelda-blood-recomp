//! `cfg_save` and `cfg_save_to`.
//!
//! Nothing dirty is success and does not touch the file. A failed write leaves
//! the dirty and removed flags set and records `last_save_ok` as false.

use std::path::Path;

use crate::error::{Error, Result};
use crate::file_io::{self, SaveRead};
use crate::ini_write::{self, IniSlot};
use crate::settings::Settings;

impl Settings {
    pub fn save(&mut self) -> Result<()> {
        let path = self.inner.lock().ini_path.clone();
        match path {
            Some(path) => self.save_to(&path),
            None => {
                self.inner.set_save_ok(false);
                Err(Error::SaveFailed)
            }
        }
    }

    pub fn save_to(&mut self, path: &Path) -> Result<()> {
        let mut table = self.inner.lock();
        if !table.slots.iter().any(|slot| slot.dirty || slot.removed) {
            self.inner.set_save_ok(true);
            return Ok(());
        }
        let original = match file_io::read_for_save(path) {
            SaveRead::Unreadable => {
                self.inner.set_save_ok(false);
                return Err(Error::SaveFailed);
            }
            SaveRead::Bytes(bytes) => bytes,
        };
        let rendered = {
            let view: Vec<IniSlot<'_>> = table
                .slots
                .iter()
                .map(|slot| IniSlot {
                    key: &slot.key,
                    value: slot.value.as_deref(),
                    dirty: slot.dirty,
                    removed: slot.removed,
                })
                .collect();
            ini_write::render_ini(&original, &view)
        };
        if !file_io::write_atomic(path, &rendered) {
            self.inner.set_save_ok(false);
            return Err(Error::SaveFailed);
        }
        for slot in &mut table.slots {
            slot.dirty = false;
            slot.removed = false;
        }
        self.inner.set_save_ok(true);
        Ok(())
    }
}
