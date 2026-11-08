//! Host-function registry lifetime: the slot list, the phase, and seal.
//!
//! Binding a name, the linked override tables, call counts, and running a
//! call each live in their own module.

mod bind;
mod bridge;
mod dispatch;
mod report;
mod tables;

#[cfg(test)]
mod testing;

use std::fmt;
use std::sync::atomic::AtomicU64;
use std::sync::Mutex;

use crate::addr::GuestAddr;
use crate::error::Error;
use crate::table::{HostCallTable, HostCallTarget};
use cpu::GuestFn;

/// Registry lifetime. The C tables are fixed before guest threads start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RegistryPhase {
    /// `hostfn_register` and `hostfn_add_override` are still allowed.
    Open,
    /// `hostfn_seal` has run. Registration is closed. Lookups take no lock
    /// beyond the registry mutex that keeps the slot list stable.
    Sealed,
}

struct Slot {
    name: &'static str,
    function: GuestFn,
    original: u64,
    calls: AtomicU64,
    blocking: bool,
}

struct Inner {
    phase: RegistryPhase,
    slots: Vec<Slot>,
    added: Vec<crate::entry::HostEntry>,
    overrides: Vec<crate::entry::HostEntry>,
    observers: Vec<crate::entry::HostEntry>,
    loaded: bool,
    table: HostCallTable,
}

/// Host-function registry.
///
/// The C runtime keeps this state in the process and seals it before guest
/// threads start. Methods take a shared reference so a host function can
/// re-enter [`Self::call_original`] or [`Self::calls`]. The mutex is not held
/// across the host or guest function.
pub struct HostRegistry {
    inner: Mutex<Inner>,
}

impl fmt::Debug for HostRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let inner = self.lock();
        f.debug_struct("HostRegistry")
            .field("phase", &inner.phase)
            .field("slots", &inner.slots.len())
            .field("added_overrides", &inner.added.len())
            .finish()
    }
}

impl HostRegistry {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                phase: RegistryPhase::Open,
                slots: Vec::new(),
                added: Vec::new(),
                overrides: Vec::new(),
                observers: Vec::new(),
                loaded: false,
                table: HostCallTable::new(),
            }),
        }
    }

    pub fn phase(&self) -> RegistryPhase {
        self.lock().phase
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// `hostfn_seal`. Idempotent. Registers the return sentinel in the
    /// host-call table. The sentinel occupies one table entry, so a registry
    /// that has already filled [`crate::HOST_CALL_LIMIT`] entries cannot seal.
    ///
    /// Does not build the flat module table.
    pub fn seal(&self) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase == RegistryPhase::Sealed {
            return Ok(());
        }
        inner.table.register(
            GuestAddr::RETURN_TO_HOST.get(),
            HostCallTarget::ReturnSentinel,
        )?;
        inner.table.mark_ready();
        inner.phase = RegistryPhase::Sealed;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::testing::nop;
    use super::{HostRegistry, RegistryPhase};
    use crate::addr::{GuestAddr, HOSTFN_STRIDE};
    use crate::error::Error;
    use crate::table::HostCallTarget;

    #[test]
    fn seal_publishes_the_entry_and_the_return_sentinel() {
        let registry = HostRegistry::new();
        let addr = registry.register("sym", nop).unwrap();
        registry.seal().unwrap();
        registry.seal().unwrap();
        assert_eq!(registry.phase(), RegistryPhase::Sealed);
        assert_eq!(registry.lookup(addr.get()), Some(HostCallTarget::Entry));
        assert_eq!(
            registry.lookup(GuestAddr::RETURN_TO_HOST),
            Some(HostCallTarget::ReturnSentinel)
        );
        assert_eq!(
            registry.lookup(GuestAddr::new(addr.get().get() + HOSTFN_STRIDE)),
            None
        );
        assert_eq!(registry.register("later", nop), Err(Error::AlreadySealed));
        assert_eq!(registry.slot(addr).unwrap().name(), "sym");
    }
}
