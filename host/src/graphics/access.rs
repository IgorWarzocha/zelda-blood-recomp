//! Short frontend admission; yield a guest core only on real contention/waits.
use super::{BootFault, State, active};
use std::sync::{Mutex, TryLockError};
#[cfg(feature = "legacy-nvn")]
use {super::Progress, crate::native_threads::Wake, std::sync::Arc};

pub(super) fn try_state<T>(
    graphics: &Mutex<State>,
    body: impl FnOnce(&mut State) -> Result<T, BootFault>,
) -> Result<Option<T>, BootFault> {
    match graphics.try_lock() {
        Ok(mut state) => {
            let result = body(&mut state);
            drop(state);
            result.map(Some)
        }
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Poisoned(_)) => Err(BootFault::Poisoned { what: "graphics" }),
    }
}

/// Bodies may access NVN x/v registers, but must not wait on the GPU, copy
/// canonical results, call guest code or schedule. A wait's core-back/checkpoint
/// always runs after the guard drops.
pub(super) fn state<T>(
    cpu: &mut cpu::Cpu,
    body: impl FnOnce(&mut State, &mut cpu::Cpu) -> Result<T, BootFault>,
) -> Result<T, BootFault> {
    let graphics = active::with_rest(|rest| rest.graphics.clone());
    let mut body = Some(body);
    let result = try_state(&graphics, |s| {
        body.take().expect("state body executes once")(s, cpu)
    });
    if let Some(result) = result? {
        return Ok(result);
    }
    // wait_host owns the live CPU while polling. Only on contention, lend the
    // NVN callback an independent x/v payload, not an aliased &mut Cpu. Never
    // clone guest-jump, fiber, thread or native ownership links into it.
    let mut registers = cpu::Cpu::new();
    registers.x = cpu.x;
    registers.v = cpu.v;
    let workers = active::with_rest(|rest| rest.workers.clone());
    let result = workers.wait_host_once(cpu, || {
        // The core is away now. Wait for the short lock directly rather than
        // polling its availability; read-only lock holders need not notify.
        let mut state = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
        let result = body.take().expect("state body executes once")(&mut state, &mut registers);
        drop(state);
        result
    });
    cpu.x = registers.x;
    cpu.v = registers.v;
    result
}

#[cfg(feature = "legacy-nvn")]
pub(super) fn wait_until(
    cpu: &mut cpu::Cpu,
    ready: impl FnMut(&mut State) -> Result<bool, BootFault>,
) -> Result<(), BootFault> {
    wait_on(cpu, |progress| &progress.guest, ready)
}

#[cfg(feature = "legacy-nvn")]
pub(super) fn wait_on(
    cpu: &mut cpu::Cpu,
    source: fn(&Progress) -> &Arc<Wake>,
    mut ready: impl FnMut(&mut State) -> Result<bool, BootFault>,
) -> Result<(), BootFault> {
    let graphics = active::with_rest(|rest| rest.graphics.clone());
    if try_state(&graphics, &mut ready)? == Some(true) {
        return Ok(());
    }
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_on(cpu, source(workers.graphics_progress()), None, || {
        let mut state = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?;
        ready(&mut state).map(|ready| ready.then_some(()))
    })
}
