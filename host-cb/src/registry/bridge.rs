//! `rt_call` and `rt_original`.

use super::HostRegistry;
use crate::addr::{GuestAddr, slot_index};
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
        let original = if let Some(sealed) = self.sealed.get() {
            sealed.original(cpu.pc)?
        } else {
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
