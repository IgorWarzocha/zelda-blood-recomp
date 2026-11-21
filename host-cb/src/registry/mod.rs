//! Host-function registry lifetime: the slot list, the phase, and seal.
//!
//! Binding a name, the linked override tables, call counts, and running a
//! call each live in their own module.

mod bind;
mod bridge;
mod dispatch;
mod report;
mod retained;
pub use retained::RegisteredCall;
mod sealed;
mod tables;

use std::fmt;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, OnceLock};

use crate::addr::GuestAddr;
use crate::error::Error;
use crate::table::{HostCallTable, HostCallTarget};
use cpu::GuestFn;

/// Registry lifetime. The C tables are fixed before guest threads start.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RegistryPhase {
    /// `hostfn_register` and `hostfn_add_override` are still allowed.
    Open,
    /// `hostfn_seal` published immutable dispatch and policy. Registration is
    /// closed; execution readers never acquire the registration mutex.
    Sealed,
}

struct Slot {
    name: &'static str,
    function: GuestFn,
    original: u64,
    calls: Arc<AtomicU64>,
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
    sealed: OnceLock<sealed::Sealed>,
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
            sealed: OnceLock::new(),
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
        if self.sealed.get().is_some() {
            RegistryPhase::Sealed
        } else {
            self.lock().phase
        }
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
        if self.sealed.get().is_some() {
            return Ok(());
        }
        let mut inner = self.lock();
        if inner.phase == RegistryPhase::Sealed {
            return Ok(());
        }
        inner.table.register(
            GuestAddr::RETURN_TO_HOST.get(),
            HostCallTarget::ReturnSentinel,
        )?;
        inner.table.mark_ready();
        // Publish while holding the mutation lock. Later bind/install attempts
        // observe Sealed; readers see only the complete table and slot policy.
        assert!(
            self.sealed.set(sealed::Sealed::new(&inner)).is_ok(),
            "registry published twice"
        );
        inner.phase = RegistryPhase::Sealed;
        Ok(())
    }
}
