//! SDK guards drop before any nested wait can restore guest execution.
use crate::{active, fault::BootFault};
use std::sync::{Mutex, TryLockError};

pub(super) fn with_owner<T, S>(
    cpu: &mut cpu::Cpu,
    device: &Mutex<S>,
    what: &'static str,
    body: impl FnOnce(&mut S, &mut cpu::Cpu) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    with_owner_marked(cpu, device, what, |state, cpu, _| body(state, cpu))
}

pub(super) fn with_owner_marked<T, S>(
    cpu: &mut cpu::Cpu,
    device: &Mutex<S>,
    what: &'static str,
    body: impl FnOnce(&mut S, &mut cpu::Cpu, bool) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    crate::native_threads::with_host_owners(cpu, |cpu| {
        let poisoned = BootFault::Poisoned { what };
        match device.try_lock() {
            Ok(mut device) => return body(&mut device, cpu, false),
            Err(TryLockError::Poisoned(_)) => return Err(poisoned),
            Err(TryLockError::WouldBlock) => {}
        }
        // Drop the vCPU grant before blocking on the actual SDK owner.
        let mut registers = cpu::Cpu::new();
        registers.x = cpu.x;
        registers.v = cpu.v;
        let workers = active::with_rest(|rest| rest.workers.clone());
        let result = workers.wait_host_once(cpu, || {
            let mut device = device.lock().map_err(|_| poisoned)?;
            body(&mut device, &mut registers, true)
        });
        cpu.x = registers.x;
        cpu.v = registers.v;
        result
    })
}
