//! `rt_call` and `rt_original`.

use super::HostRegistry;
use crate::addr::{slot_index, GuestAddr};
use crate::args::CallArgs;
use crate::error::Error;
use cpu::Cpu;

impl HostRegistry {
    /// `rt_call`. Writes `args` into `x0`..`x7`, sets `x30` to the return
    /// sentinel, dispatches, restores `x30` and `pc`, and returns `x0`.
    /// Does not touch `sp`. Seals on first use. Does not sync the host MXCSR.
    pub fn call_guest(
        &self,
        cpu: &mut Cpu,
        target: GuestAddr,
        args: CallArgs,
    ) -> Result<u64, Error> {
        self.seal()?;
        let saved_lr = cpu.x[30];
        let saved_pc = cpu.pc;
        for (index, value) in args.as_slice().iter().enumerate() {
            cpu.x[index] = *value;
        }
        cpu.x[30] = GuestAddr::RETURN_TO_HOST.get();
        cpu.pc = target.get();
        let dispatched = self.dispatch(cpu);
        cpu.x[30] = saved_lr;
        cpu.pc = saved_pc;
        dispatched?;
        Ok(cpu.x[0])
    }

    /// `rt_original`. From an observer, dispatches that slot's guest definition
    /// with the current `x0`..`x7` and returns `x0`. Uses `cpu.pc`. The
    /// definition must itself be in the host-call table; module code is not.
    pub fn call_original(&self, cpu: &mut Cpu) -> Result<u64, Error> {
        let original = {
            let inner = self.lock();
            let pc = cpu.pc;
            let index = slot_index(pc).ok_or(Error::NotAnObserver { pc })?;
            let slot = inner.slots.get(index).ok_or(Error::NotAnObserver { pc })?;
            if slot.original == 0 {
                return Err(Error::NotAnObserver { pc });
            }
            slot.original
        };
        let saved_lr = cpu.x[30];
        let saved_pc = cpu.pc;
        cpu.x[30] = GuestAddr::RETURN_TO_HOST.get();
        cpu.pc = original;
        let dispatched = self.dispatch(cpu);
        cpu.x[30] = saved_lr;
        cpu.pc = saved_pc;
        dispatched?;
        Ok(cpu.x[0])
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{fresh_cpu, nop};
    use super::super::HostRegistry;
    use crate::addr::GuestAddr;
    use crate::args::CallArgs;
    use crate::error::Error;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn call_guest_writes_arguments_and_restores_link_and_pc() {
        static HITS: AtomicU64 = AtomicU64::new(0);
        extern "C" fn hit(_: *mut cpu::Cpu) {
            HITS.fetch_add(1, Ordering::Relaxed);
        }
        HITS.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let addr = registry.register("sym", hit).unwrap();
        let mut cpu = fresh_cpu();
        cpu.x[0] = 99;
        cpu.x[2] = 5;
        cpu.x[19] = 19;
        cpu.x[30] = 0x11;
        cpu.pc = 0x22;
        cpu.sp = 0x1000;
        let result = registry
            .call_guest(&mut cpu, addr.get(), CallArgs::new(&[7, 8]).unwrap())
            .unwrap();
        assert_eq!(result, 7);
        assert_eq!(cpu.x[0], 7);
        assert_eq!(cpu.x[1], 8);
        assert_eq!(cpu.x[2], 5);
        assert_eq!(cpu.x[19], 19);
        assert_eq!(cpu.x[30], 0x11);
        assert_eq!(cpu.pc, 0x22);
        assert_eq!(cpu.sp, 0x1000);
        assert_eq!(HITS.load(Ordering::Relaxed), 1);
        assert_eq!(registry.phase(), crate::RegistryPhase::Sealed);
        assert_eq!(registry.calls(), 1);
    }

    #[test]
    fn call_guest_to_a_missing_address_restores_the_cpu() {
        let registry = HostRegistry::new();
        let mut cpu = fresh_cpu();
        cpu.x[30] = 0x11;
        cpu.pc = 0x22;
        cpu.sp = 0x1000;
        let missing = GuestAddr::new(0x40);
        let error = registry
            .call_guest(&mut cpu, missing, CallArgs::new(&[]).unwrap())
            .unwrap_err();
        assert_eq!(error, Error::UnregisteredEntry { pc: missing.get() });
        assert_eq!(cpu.x[30], 0x11);
        assert_eq!(cpu.pc, 0x22);
        assert_eq!(cpu.sp, 0x1000);
        assert_eq!(registry.phase(), crate::RegistryPhase::Sealed);
    }

    #[test]
    fn call_original_dispatches_the_recorded_guest_definition() {
        static ORIGINAL: AtomicU64 = AtomicU64::new(0);
        static OBSERVER: AtomicU64 = AtomicU64::new(0);
        extern "C" fn original(_: *mut cpu::Cpu) {
            ORIGINAL.fetch_add(1, Ordering::Relaxed);
        }
        extern "C" fn observer(_: *mut cpu::Cpu) {
            OBSERVER.fetch_add(1, Ordering::Relaxed);
        }
        ORIGINAL.store(0, Ordering::Relaxed);
        OBSERVER.store(0, Ordering::Relaxed);
        let registry = HostRegistry::new();
        let original_addr = GuestAddr::new(0x80);
        registry.register_host(original_addr, original).unwrap();
        let slot = registry
            .register_observer("obs", observer, original_addr)
            .unwrap();
        let again = registry
            .register_observer("obs", observer, original_addr)
            .unwrap();
        assert_eq!(slot, again);
        assert_eq!(registry.slot(slot).unwrap().original(), Some(original_addr));
        registry.seal().unwrap();
        let mut cpu = fresh_cpu();
        cpu.pc = slot.get().get();
        cpu.x[0] = 5;
        cpu.x[30] = 0x11;
        let saved_pc = cpu.pc;
        assert_eq!(registry.call_original(&mut cpu).unwrap(), 5);
        assert_eq!(ORIGINAL.load(Ordering::Relaxed), 1);
        assert_eq!(OBSERVER.load(Ordering::Relaxed), 0);
        assert_eq!(cpu.pc, saved_pc);
        assert_eq!(cpu.x[30], 0x11);
        assert_eq!(registry.calls(), 0);
    }

    #[test]
    fn call_original_rejects_a_plain_slot_without_changing_pc() {
        let registry = HostRegistry::new();
        let slot = registry.register("plain", nop).unwrap();
        let empty = registry
            .register_observer("empty", nop, GuestAddr::new(0))
            .unwrap();
        assert!(registry.slot(empty).unwrap().original().is_none());
        let mut cpu = fresh_cpu();
        cpu.pc = empty.get().get();
        assert_eq!(
            registry.call_original(&mut cpu),
            Err(Error::NotAnObserver {
                pc: empty.get().get()
            })
        );
        assert_eq!(cpu.pc, empty.get().get());
        assert_eq!(cpu.x[30], 0);
        cpu.pc = slot.get().get();
        cpu.x[30] = 3;
        assert_eq!(
            registry.call_original(&mut cpu),
            Err(Error::NotAnObserver {
                pc: slot.get().get()
            })
        );
        assert_eq!(cpu.pc, slot.get().get());
        assert_eq!(cpu.x[30], 3);
        cpu.pc = slot.get().get() + 1;
        assert_eq!(
            registry.call_original(&mut cpu),
            Err(Error::NotAnObserver {
                pc: slot.get().get() + 1
            })
        );
        assert_eq!(cpu.pc, slot.get().get() + 1);
        assert_eq!(cpu.x[30], 3);
    }
}
