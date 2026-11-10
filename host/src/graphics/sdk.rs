use super::{fault, name, run, state};
use crate::fault::BootFault;

pub(super) extern "C" fn bootstrap(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| lookup(cpu, cpu.x[0]));
}
pub(super) extern "C" fn get_proc(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| lookup(cpu, cpu.x[1]));
}

fn lookup(cpu: &mut cpu::Cpu, address: u64) -> Result<(), BootFault> {
    let name = if address == 0 {
        "(null)".into()
    } else {
        name(address)?
    };
    cpu.x[0] = state(cpu, |state, _| {
        Ok(state.procedures.get(name.as_str()).copied().unwrap_or(0))
    })?;
    Ok(())
}

pub(super) extern "C" fn allocator(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(cpu, |state, cpu| {
            state.nv.set_graphics_allocator(ipc::graphics::Allocator {
                alloc: cpu.x[0],
                free: cpu.x[1],
                realloc: cpu.x[2],
                user: cpu.x[3],
            });
            Ok(())
        })
    });
}
pub(super) extern "C" fn devtools(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(cpu, |state, cpu| {
            state.nv.set_devtools_allocator(ipc::graphics::Allocator {
                alloc: cpu.x[0],
                free: cpu.x[1],
                realloc: cpu.x[2],
                user: cpu.x[3],
            });
            Ok(())
        })
    });
}
pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(cpu, |state, cpu| {
            state
                .nv
                .initialize_graphics(cpu.x[0], cpu.x[1])
                .map_err(fault)
        })
    });
}
pub(super) extern "C" fn init_check(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        state(cpu, |state, _| {
            state.nv.init_check();
            Ok(())
        })
    });
}
