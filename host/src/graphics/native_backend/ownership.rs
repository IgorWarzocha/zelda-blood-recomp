//! SDK guards drop before any nested wait can restore guest execution.
use super::GuestDevice;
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

/// Admit both native and exact SDK owners without holding GuestDevice across
/// contention. Call without another SDK guard. The callback runs exactly once,
/// after both owners are held, so byte observations and effects are not replayed.
pub(super) fn with_native_owner<T, S>(
    cpu: &mut cpu::Cpu,
    gpu: &Mutex<GuestDevice>,
    owner: &Mutex<S>,
    what: &'static str,
    body: impl FnOnce(&mut GuestDevice, &mut S, &mut cpu::Cpu, bool) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let mut body = Some(body);
    let mut waited = false;
    loop {
        let completed = with_owner_marked(cpu, gpu, "native NVN device", |gpu, cpu, _| {
            let mut state = match owner.try_lock() {
                Ok(state) => state,
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Poisoned(_)) => return Err(BootFault::Poisoned { what }),
            };
            body.take().expect("one admitted native callback")(gpu, &mut state, cpu, waited)
                .map(Some)
        })?;
        if let Some(completed) = completed {
            return Ok(completed);
        }
        // Nothing in the callback has run. Keep its original owner identity,
        // release the device, and wait without an enclosing SDK guard.
        with_owner_marked(cpu, owner, what, |_, _, _| Ok(()))?;
        waited = true;
    }
}
