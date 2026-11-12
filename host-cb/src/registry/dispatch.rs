//! `hostfn_entry`: look up `cpu.pc` in the host-call table and run it.

use super::HostRegistry;
use crate::addr::GuestAddr;
use crate::error::Error;
use crate::table::HostCallTarget;
use cpu::Cpu;

impl HostRegistry {
    /// `rt_dispatch_lookup` for a host address. `None` before seal, and `None`
    /// when the probe hits an empty slot. A registered slot is
    /// [`HostCallTarget::Entry`], not the slot's own function.
    pub fn lookup(&self, addr: GuestAddr) -> Option<HostCallTarget> {
        self.sealed.get()?.lookup(addr.get())
    }

    /// Dispatch `cpu.pc` through the host-call table.
    ///
    /// A [`HostCallTarget::Entry`] increments that slot's call count and runs
    /// its function. A blocking `nn::fs` slot is still invoked: the kernel
    /// owns giving up the virtual core, and it owns the host-depth word in the
    /// thread prefix. `RT_TRACE_HOSTCALL` stays with the log. `rt_fpcr_sync`
    /// stays with the guest CPU.
    pub fn dispatch(&self, cpu: &mut Cpu) -> Result<(), Error> {
        self.sealed.get().ok_or(Error::NotSealed)?.dispatch(cpu)
    }
}
