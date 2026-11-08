//! Probe overrides and the linked `HOST_OVERRIDE` / `HOST_OBSERVER` tables.

use super::{HostRegistry, RegistryPhase};
use crate::entry::{HostEntry, HostTable, MAX_ADDED_OVERRIDES};
use crate::error::Error;
use cpu::GuestFn;

impl HostRegistry {
    /// `hostfn_add_override`. A probe override outside the linker table, before load.
    pub fn add_override(&self, name: &'static str, function: GuestFn) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.loaded {
            return Err(Error::OverrideAfterLoad);
        }
        if inner.added.len() == MAX_ADDED_OVERRIDES {
            return Err(Error::TooManyAddedOverrides);
        }
        inner.added.push(HostEntry { name, function });
        Ok(())
    }

    /// The loader has run (`ldr_count() != 0`). Further probe overrides fail.
    pub fn mark_modules_loaded(&self) {
        self.lock().loaded = true;
    }

    /// Replace one linked table. `hostfn_table_size` walks this, not probe overrides.
    /// Refused after [`Self::seal`].
    pub fn install_table(&self, table: HostTable, entries: &[HostEntry]) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        let dest = match table {
            HostTable::Overrides => &mut inner.overrides,
            HostTable::Observers => &mut inner.observers,
        };
        dest.clear();
        dest.extend_from_slice(entries);
        Ok(())
    }

    /// `hostfn_override`. Added probe overrides win, then the linked table.
    /// `None` when no override is bound.
    pub fn override_fn(&self, name: &str) -> Option<GuestFn> {
        let inner = self.lock();
        find_fn(&inner.added, name).or_else(|| find_fn(&inner.overrides, name))
    }

    /// `hostfn_observer`. `None` when no observer is bound.
    pub fn observer_fn(&self, name: &str) -> Option<GuestFn> {
        let inner = self.lock();
        find_fn(&inner.observers, name)
    }

    /// `hostfn_table_size`. Linked entries in `table`, not probe overrides.
    pub fn table_size(&self, table: HostTable) -> usize {
        let inner = self.lock();
        linked(&inner, table).len()
    }

    /// `hostfn_table_name`. `None` past the end of `table`.
    pub fn table_name(&self, table: HostTable, index: usize) -> Option<&'static str> {
        let inner = self.lock();
        linked(&inner, table).get(index).map(|entry| entry.name)
    }
}

fn find_fn(entries: &[HostEntry], name: &str) -> Option<GuestFn> {
    entries
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.function)
}

fn linked(inner: &super::Inner, table: HostTable) -> &[HostEntry] {
    match table {
        HostTable::Overrides => &inner.overrides,
        HostTable::Observers => &inner.observers,
    }
}
