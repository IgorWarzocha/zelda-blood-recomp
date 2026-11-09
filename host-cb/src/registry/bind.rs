//! `hostfn_register`, `hostfn_register_observer`, and `rt_register_host`.

use std::sync::atomic::AtomicU64;

use super::{HostRegistry, RegistryPhase, Slot};
use crate::addr::{GuestAddr, HostFnAddr, MAX_HOST_FNS};
use crate::entry::blocks_virtual_core;
use crate::error::Error;
use crate::table::HostCallTarget;
use cpu::GuestFn;

impl HostRegistry {
    /// `hostfn_register`. The same `(name, function)` pair returns the same
    /// address. Allowed only while [`RegistryPhase::Open`].
    pub fn register(&self, name: &'static str, function: GuestFn) -> Result<HostFnAddr, Error> {
        self.bind(name, function, None)
    }

    /// `hostfn_register_observer`. Records the guest definition `rt_original`
    /// calls, including when the binding was already registered.
    pub fn register_observer(
        &self,
        name: &'static str,
        function: GuestFn,
        original: GuestAddr,
    ) -> Result<HostFnAddr, Error> {
        self.bind(name, function, Some(original))
    }

    fn bind(
        &self,
        name: &'static str,
        function: GuestFn,
        original: Option<GuestAddr>,
    ) -> Result<HostFnAddr, Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        if let Some(index) = find_binding(&inner.slots, name, function) {
            if let Some(original) = original {
                inner.slots[index].original = original.get();
            }
            return HostFnAddr::from_index(index as u32);
        }
        if inner.slots.len() == MAX_HOST_FNS {
            return Err(Error::TooManyHostFns);
        }
        let addr = HostFnAddr::from_index(inner.slots.len() as u32)?;
        let slot = Slot {
            name,
            function,
            original: original.map(GuestAddr::get).unwrap_or(0),
            calls: AtomicU64::new(0),
            blocking: blocks_virtual_core(name),
        };
        inner.slots.push(slot);
        if let Err(error) = inner
            .table
            .register(addr.get().get(), HostCallTarget::Entry)
        {
            inner.slots.pop();
            return Err(error);
        }
        Ok(addr)
    }

    /// `rt_register_host`. A function at a guest address that is not a counted
    /// host-function slot. Refused after [`Self::seal`].
    pub fn register_host(&self, addr: GuestAddr, function: GuestFn) -> Result<(), Error> {
        let mut inner = self.lock();
        if inner.phase != RegistryPhase::Open {
            return Err(Error::AlreadySealed);
        }
        inner
            .table
            .register(addr.get(), HostCallTarget::Direct(function))
    }
}

fn find_binding(slots: &[Slot], name: &str, function: GuestFn) -> Option<usize> {
    slots
        .iter()
        .position(|slot| slot.name == name && slot.function == function)
}

#[cfg(test)]
mod tests {
    use super::super::testing::nop;
    use super::super::{HostRegistry, RegistryPhase};
    use crate::addr::{GuestAddr, HOSTFN_BASE, HostFnAddr};
    use crate::error::Error;
    use crate::table::HOST_CALL_LIMIT;

    #[test]
    fn a_full_host_call_table_cannot_seal() {
        let registry = HostRegistry::new();
        let base = HOSTFN_BASE.get();
        for index in 0..HOST_CALL_LIMIT {
            registry
                .register_host(GuestAddr::new(base + 4 * index as u64), nop)
                .unwrap();
        }
        assert_eq!(
            registry.register_host(GuestAddr::new(base + 4 * HOST_CALL_LIMIT as u64), nop),
            Err(Error::HostTableFull)
        );
        assert_eq!(registry.register("sym", nop), Err(Error::HostTableFull));
        assert!(registry.slot(HostFnAddr::from_index(0).unwrap()).is_none());
        assert_eq!(registry.seal(), Err(Error::HostTableFull));
        assert_eq!(registry.phase(), RegistryPhase::Open);
    }
}
