//! One fixed-refresh SDR display. Optional VI hints do not enable HDR or VRR.
use super::{fault, run, state, write};
use crate::{active, fault::BootFault};

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        if state(cpu, |state, _| Ok(state.identities.is_some()))? {
            return Ok(());
        }
        let identities = active::with_space(|space| {
            let mut identities = [0; 3];
            for identity in &mut identities {
                *identity = space.kernel_alloc(64, 16)?.get();
                space.write(memory::GuestAddr::new(*identity), &[0; 64])?;
            }
            Ok(identities)
        })
        .map_err(|detail| BootFault::Memory { detail })?;
        state(cpu, |state, _| {
            state.identities = Some(identities);
            Ok(())
        })
    });
}

fn identity(cpu: &mut cpu::Cpu, index: usize) -> Result<(), BootFault> {
    let identities = state(cpu, |state, _| Ok(state.identities))?;
    let Some(identities) = identities else {
        cpu.x[0] = 0xf601;
        return Ok(());
    };
    if cpu.x[0] == 0 || (index > 0 && cpu.x[1] != identities[index - 1]) {
        cpu.x[0] = 0xf601;
        return Ok(());
    }
    let output = cpu.x[0];
    super::admit_cpu_write_ranges(cpu, &[(output, 8)])?;
    write(cpu.x[0], &identities[index].to_le_bytes())?;
    cpu.x[0] = 0;
    Ok(())
}

pub(super) extern "C" fn open_display(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| identity(cpu, 0));
}
pub(super) extern "C" fn create_layer(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| identity(cpu, 1));
}
pub(super) extern "C" fn native_window(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| identity(cpu, 2));
}

pub(super) extern "C" fn vsync(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let address = cpu.x[0];
        let display = cpu.x[1];
        let (identities, functions, bound) = state(cpu, |state, _| {
            Ok((state.identities, state.event_functions, state.vsync_address))
        })?;
        if address == 0 || identities.is_none_or(|identities| identities[0] != display) {
            cpu.x[0] = 0xf601;
            return Ok(());
        }
        if bound == Some(address) {
            cpu.x[0] = 0;
            return Ok(());
        }
        let (create, writable) =
            functions.ok_or_else(|| fault("VI system event symbols were not installed"))?;
        crate::enter::call_guest(cpu, create, &[address, 1, 1])?;
        if cpu.x[0] as u32 != 0 {
            return Err(fault(format!("CreateSystemEvent returned {:#x}", cpu.x[0])));
        }
        crate::enter::call_guest(cpu, writable, &[address])?;
        let event = crate::presentation::event_id(kernel::Handle::from_raw(cpu.x[0] as u32))?;
        let clock = crate::presentation::Vsync::new()?;
        clock.bind(event)?;
        state(cpu, |state, _| {
            state.vsync = Some(clock);
            state.vsync_address = Some(address);
            Ok(())
        })?;
        cpu.x[0] = 0;
        Ok(())
    });
}

pub(super) extern "C" fn hdr_status(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        if cpu.x[0] != 0 {
            let output = cpu.x[0];
            super::admit_cpu_write_ranges(cpu, &[(output, 1)])?;
            write(cpu.x[0], &[0])?;
        }
        cpu.x[0] = 0;
        Ok(())
    });
}
pub(super) extern "C" fn paper_white(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        if cpu.x[0] != 0 {
            let output = cpu.x[0];
            super::admit_cpu_write_ranges(cpu, &[(output, 2)])?;
            write(cpu.x[0], &203u16.to_le_bytes())?;
        }
        cpu.x[0] = 0;
        Ok(())
    });
}
pub(super) extern "C" fn vrr(cpu: *mut cpu::Cpu) {
    hdr_status(cpu);
}

// These are optional presentation hints, not a request to create a display mode.
// Like the working C host, keep fixed FIFO presentation and ignore HDR metadata
// while reporting HDR/VRR unavailable. Never claim either capability is enabled.
fn fixed_display_hint(cpu: &mut cpu::Cpu, identity: usize) -> Result<(), BootFault> {
    cpu.x[0] = if state(cpu, |state, cpu| {
        Ok(state
            .identities
            .is_some_and(|ids| ids[identity] == cpu.x[0]))
    })? {
        0
    } else {
        0xf601
    };
    Ok(())
}

pub(super) extern "C" fn display_hint(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| fixed_display_hint(cpu, 0));
}

pub(super) extern "C" fn layer_hint(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| fixed_display_hint(cpu, 1));
}
