//! `hostfn_entry`: look up `cpu.pc` in the host-call table and run it.

use std::sync::atomic::Ordering;

use super::{HostRegistry, RegistryPhase};
use crate::addr::{GuestAddr, slot_index};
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
