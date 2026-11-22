//! NFC state and a genuine, initially clear availability event.

use super::{memory as mem, run, run_with_cpu, state};
use crate::{active, fault::BootFault};

macro_rules! query {
    ($name:ident, $body:expr) => {
        pub(super) extern "C" fn $name(cpu: *mut cpu::Cpu) {
            run(cpu, false, |_| state($body));
        }
    };
}
query!(initialize, |s| Ok(u64::from(s.nfp.initialize().0)));
query!(finalize, |s| Ok(u64::from(s.nfp.finalize().0)));
query!(get_state, |s| Ok(s.nfp.state()));
query!(device_state, |s| Ok(s.nfp.device_state()));
query!(no_device, |s| Ok(u64::from(s.nfp.no_device().0)));

pub(super) extern "C" fn list(cpu: *mut cpu::Cpu) {
    run_with_cpu(cpu, false, |cpu, a| {
        if a[1] != 0 {
            mem::write(cpu, a[1], &0i32.to_le_bytes())?;
        }
        Ok(u64::from(ipc::system::NFP_DEVICE_NOT_FOUND.0))
    });
}

pub(super) extern "C" fn availability(cpu: *mut cpu::Cpu) {
    if cpu.is_null() {
        return;
    }
    // SAFETY: synchronous callback owns its live register file, including nested guest calls.
    let cpu = unsafe { &mut *cpu };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    if let Err(error) = bind_availability(cpu) {
        active::with_rest(|rest| rest.error = Some(error));
    }
}

fn bind_availability(cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
    let address = cpu.x[0];
    state(|s| s.nfp.availability_event(address))?;
    if state(|s| Ok(s.nfp_events.contains(&address)))? {
        cpu.x[0] = 0;
        return Ok(());
    }
    let create = state(|s| {
        s.create_system_event.ok_or(ipc::Error::Fatal(
            "nn::nfp::AttachAvailabilityChangeEvent: CreateSystemEvent was not installed",
        ))
    })?;
    // Manual clear, interprocess: same SystemEvent construction as the C runtime.
    crate::enter::call_guest(cpu, create, &[address, 0, 1])?;
    if cpu.x[0] as u32 != 0 {
        return Err(BootFault::Ipc {
            detail: ipc::Error::Fatal(
                "nn::nfp::AttachAvailabilityChangeEvent: CreateSystemEvent failed",
            ),
        });
    }
    state(|s| {
        s.nfp_events.insert(address);
        Ok(())
    })?;
    cpu.x[0] = 0;
    Ok(())
}
