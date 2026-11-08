//! `hostfn_entry`: look up `cpu.pc` in the host-call table and run it.

use std::sync::atomic::Ordering;

use super::{HostRegistry, RegistryPhase};
use crate::addr::{slot_index, GuestAddr};
use crate::error::Error;
use crate::table::HostCallTarget;
use cpu::{Cpu, GuestFn};

impl HostRegistry {
    /// `rt_dispatch_lookup` for a host address. `None` before seal, and `None`
    /// when the probe hits an empty slot. A registered slot is
    /// [`HostCallTarget::Entry`], not the slot's own function.
    pub fn lookup(&self, addr: GuestAddr) -> Option<HostCallTarget> {
        let inner = self.lock();
        if inner.phase != RegistryPhase::Sealed {
            return None;
        }
        inner.table.lookup(addr.get())
    }

    /// Dispatch `cpu.pc` through the host-call table.
    ///
    /// A [`HostCallTarget::Entry`] increments that slot's call count and runs
    /// its function. A blocking `nn::fs` slot is still invoked: the kernel
    /// owns giving up the virtual core, and it owns the host-depth word in the
    /// thread prefix. `RT_TRACE_HOSTCALL` stays with the log. `rt_fpcr_sync`
    /// stays with the guest CPU.
    pub fn dispatch(&self, cpu: &mut Cpu) -> Result<(), Error> {
        let target = {
            let inner = self.lock();
            if inner.phase != RegistryPhase::Sealed {
                return Err(Error::NotSealed);
            }
            inner
                .table
                .lookup(cpu.pc)
                .ok_or(Error::UnregisteredEntry { pc: cpu.pc })?
        };
        self.invoke(cpu, target)
    }

    fn invoke(&self, cpu: &mut Cpu, target: HostCallTarget) -> Result<(), Error> {
        match target {
            HostCallTarget::Entry => self.enter(cpu),
            HostCallTarget::ReturnSentinel => Err(Error::ReturnSentinel { x0: cpu.x[0] }),
            HostCallTarget::Direct(function) => {
                function(cpu);
                Ok(())
            }
        }
    }

    fn enter(&self, cpu: &mut Cpu) -> Result<(), Error> {
        let function = self.entry_function(cpu.pc)?;
        function(cpu);
        Ok(())
    }

    fn entry_function(&self, pc: u64) -> Result<GuestFn, Error> {
        let inner = self.lock();
        let index = slot_index(pc).ok_or(Error::UnregisteredEntry { pc })?;
        let slot = inner
            .slots
            .get(index)
            .ok_or(Error::UnregisteredEntry { pc })?;
        slot.calls.fetch_add(1, Ordering::Relaxed);
        Ok(slot.function)
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{fresh_cpu, nop};
    use super::super::{HostRegistry, RegistryPhase};
    use crate::addr::GuestAddr;
    use crate::error::Error;
    use crate::table::HostCallTarget;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::OnceLock;

    #[test]
    fn dispatch_counts_the_slot_and_runs_its_function() {
        static HITS: AtomicU64 = AtomicU64::new(0);
        extern "C" fn hit(_: *mut cpu::Cpu) {
            HITS.fetch_add(1, Ordering::Relaxed);
        }
        HITS.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let blocking = registry.register("_ZN2nn2fs9CloseFileE", hit).unwrap();
        let quiet = registry.register("quiet", nop).unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = blocking.get().get();
        assert_eq!(registry.dispatch(&mut cpu), Err(Error::NotSealed));
        assert_eq!(HITS.load(Ordering::Relaxed), 0);
        registry.seal().unwrap();
        registry.dispatch(&mut cpu).unwrap();
        registry.dispatch(&mut cpu).unwrap();
        assert_eq!(HITS.load(Ordering::Relaxed), 2);
        assert_eq!(registry.calls(), 2);
        assert_eq!(registry.slot(blocking).unwrap().calls(), 2);
        assert!(registry.slot(blocking).unwrap().is_blocking());
        assert_eq!(registry.slot(quiet).unwrap().calls(), 0);
        cpu.pc = quiet.get().get() + 16;
        assert_eq!(
            registry.dispatch(&mut cpu),
            Err(Error::UnregisteredEntry { pc: cpu.pc })
        );
        assert_eq!(registry.calls(), 2);
    }

    #[test]
    fn a_jump_to_the_return_sentinel_is_an_error() {
        let registry = HostRegistry::new();
        registry.seal().unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = GuestAddr::RETURN_TO_HOST.get();
        cpu.x[0] = 0x42;
        assert_eq!(
            registry.dispatch(&mut cpu),
            Err(Error::ReturnSentinel { x0: 0x42 })
        );
        assert_eq!(cpu.pc, GuestAddr::RETURN_TO_HOST.get());
    }

    #[test]
    fn colliding_addresses_reach_their_own_functions() {
        static FIRST: AtomicU64 = AtomicU64::new(0);
        static SECOND: AtomicU64 = AtomicU64::new(0);
        extern "C" fn first(_: *mut cpu::Cpu) {
            FIRST.fetch_add(1, Ordering::Relaxed);
        }
        extern "C" fn second(_: *mut cpu::Cpu) {
            SECOND.fetch_add(1, Ordering::Relaxed);
        }
        FIRST.store(0, Ordering::Relaxed);
        SECOND.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let low = GuestAddr::new(0x7020_0000_30);
        let high = GuestAddr::new(0x7020_0156_40);
        assert_eq!(crate::host_hash(low.get()), crate::host_hash(high.get()));
        registry.register_host(low, first).unwrap();
        registry.register_host(high, second).unwrap();
        assert_eq!(
            registry.register_host(low, first),
            Err(Error::DuplicateHost)
        );
        assert_eq!(
            registry.register_host(GuestAddr::new(0), nop),
            Err(Error::BadHostEntry)
        );
        registry.seal().unwrap();
        assert_eq!(registry.lookup(low), Some(HostCallTarget::Direct(first)));
        assert_eq!(registry.lookup(high), Some(HostCallTarget::Direct(second)));
        let mut cpu = fresh_cpu();
        cpu.pc = high.get();
        registry.dispatch(&mut cpu).unwrap();
        cpu.pc = low.get();
        registry.dispatch(&mut cpu).unwrap();
        assert_eq!(FIRST.load(Ordering::Relaxed), 1);
        assert_eq!(SECOND.load(Ordering::Relaxed), 1);
        assert_eq!(registry.calls(), 0);
    }

    #[test]
    fn dispatch_releases_the_registry_before_the_host_function() {
        static REG: OnceLock<HostRegistry> = OnceLock::new();
        static SEEN: AtomicU64 = AtomicU64::new(0);
        extern "C" fn observer(_: *mut cpu::Cpu) {
            let calls = REG.get().unwrap().calls();
            SEEN.store(calls, Ordering::Relaxed);
        }
        SEEN.store(0, Ordering::Relaxed);
        let registry = REG.get_or_init(HostRegistry::new);
        if registry.phase() == RegistryPhase::Open {
            let addr = registry.register("reenter", observer).unwrap();
            registry.seal().unwrap();
            let mut cpu = fresh_cpu();
            cpu.pc = addr.get().get();
            registry.dispatch(&mut cpu).unwrap();
        }
        assert_eq!(SEEN.load(Ordering::Relaxed), 1);
    }
}
