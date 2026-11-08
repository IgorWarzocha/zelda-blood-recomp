//! `cfg_set`, `cfg_reset`, and `cfg_load`.
//!
//! `set` bumps the generation on every accepted call, including one that stores
//! the same text again. `reset` bumps it only when a stored value was dropped.
//! Keys the environment sets are left in place. A missing load clears the table.

use std::path::Path;

use crate::error::Result;
use crate::file_io::read_loaded;
use crate::ini_parse::{self, MAX_ENTRIES};
use crate::keys::{norm_key, prefixed};
use crate::settings::Settings;
use crate::state::Slot;

impl Settings {
    pub fn load(&mut self, path: &Path) -> Result<bool> {
        let read = read_loaded(path);
        let mut table = self.inner.lock();
        table.slots.clear();
        let Some(bytes) = read else {
            return Ok(false);
        };
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        table.slots = ini_parse::parse_ini(&bytes[..end])
            .into_iter()
            .map(|(key, value)| Slot {
                key,
                value: Some(value),
                dirty: false,
                removed: false,
            })
            .collect();
        Ok(true)
    }

    pub fn set(&mut self, name: &str, value: &str) -> Result<()> {
        if !name.starts_with("TOTK_") {
            return Ok(());
        }
        let key: String = name[5..].chars().take(63).collect();
        let key = key.to_ascii_uppercase();
        let mut table = self.inner.lock();
        if let Some(slot) = table.slots.iter_mut().find(|slot| slot.key == key) {
            if slot.value.as_deref() != Some(value) {
                slot.value = Some(value.to_string());
                slot.dirty = true;
            }
            slot.removed = false;
        } else if table.slots.len() < MAX_ENTRIES {
            table.slots.push(Slot {
                key,
                value: Some(value.to_string()),
                dirty: true,
                removed: false,
            });
        }
        drop(table);
        self.inner.bump();
        Ok(())
    }

    pub fn reset(&mut self, keys: &[&str]) -> Result<usize> {
        let mut done = 0;
        let mut table = self.inner.lock();
        for key in keys {
            let name = norm_key(key);
            if self.inner.env_of(&prefixed(&name)).is_some() {
                continue;
            }
            if let Some(slot) = table.slots.iter_mut().find(|slot| slot.key == name) {
                if slot.value.take().is_some() {
                    slot.dirty = false;
                    slot.removed = true;
                    done += 1;
                } else {
                    slot.removed = true;
                }
            } else if table.slots.len() < MAX_ENTRIES {
                table.slots.push(Slot {
                    key: name,
                    value: None,
                    dirty: false,
                    removed: true,
                });
            }
        }
        drop(table);
        if done > 0 {
            self.inner.bump();
        }
        Ok(done)
    }
}
