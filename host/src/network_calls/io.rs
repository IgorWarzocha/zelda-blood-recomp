use ipc::offline_network::{Errno, IoResult};

use super::{error, finish, read, run, shared, writable, write};
use crate::{active, fault::BootFault};

pub(super) extern "C" fn eventfd(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(cpu, shared().network.eventfd(cpu.x[0], cpu.x[1] as u32))
    });
}

pub(super) extern "C" fn close(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(cpu, shared().network.close(cpu.x[0] as i32))
    });
}

pub(super) extern "C" fn fcntl(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(
            cpu,
            shared()
                .network
                .fcntl(cpu.x[0] as i32, cpu.x[1] as u32, cpu.x[2] as u32),
        )
    });
}

fn transfer(cpu: &mut cpu::Cpu, value: Option<u64>) -> Result<Result<u64, IoResult>, BootFault> {
    let state = shared();
    let operation = state.network.begin_transfer(cpu.x[0] as i32, value);
    let poll = || match state.network.try_transfer(&operation) {
        Ok(None) => None,
        Ok(Some(value)) => Some(Ok(value)),
        Err(error) => Some(Err(error)),
    };
    // Fast paths do not yield the core. Pending paths retain only owned model data.
    if let Some(value) = poll() {
        return Ok(value);
    }
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_external(cpu, state.network.progress(), None, || Ok(poll()))
}

fn read_value(cpu: &mut cpu::Cpu, event: bool) -> Result<u64, BootFault> {
    let (address, size) = (cpu.x[1], if event { 8 } else { cpu.x[2] });
    if !event && size == 0 {
        return Ok(0);
    }
    if address == 0 || size < 8 {
        return finish(cpu, error(Errno::Inval));
    }
    if !writable(address, 8) {
        return finish(cpu, error(Errno::Fault));
    }
    match transfer(cpu, None)? {
        Ok(value) => {
            if !write(address, &value.to_le_bytes(), cpu)? {
                return finish(cpu, error(Errno::Fault));
            }
            Ok(if event { 0 } else { 8 })
        }
        Err(result) => finish(cpu, result),
    }
}

fn write_value(cpu: &mut cpu::Cpu, event: bool) -> Result<u64, BootFault> {
    let value = if event {
        cpu.x[1]
    } else {
        if cpu.x[2] == 0 {
            return Ok(0);
        }
        if cpu.x[1] == 0 || cpu.x[2] < 8 {
            return finish(cpu, error(Errno::Inval));
        }
        let mut bytes = [0; 8];
        if !read(cpu.x[1], &mut bytes, cpu)? {
            return finish(cpu, error(Errno::Fault));
        }
        u64::from_le_bytes(bytes)
    };
    match transfer(cpu, Some(value))? {
        Ok(_) => Ok(if event { 0 } else { 8 }),
        Err(result) => finish(cpu, result),
    }
}

pub(super) extern "C" fn read_bytes(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| read_value(cpu, false));
}
pub(super) extern "C" fn write_bytes(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| write_value(cpu, false));
}
pub(super) extern "C" fn event_read(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| read_value(cpu, true));
}
pub(super) extern "C" fn event_write(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| write_value(cpu, true));
}
