use super::{errno_address, finish, read, run, shared, write};
use crate::fault::BootFault;

pub(super) extern "C" fn initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.initialize()));
}

pub(super) extern "C" fn initialized(cpu: *mut cpu::Cpu) {
    run(cpu, |_| Ok(shared().network.is_initialized()));
}

pub(super) extern "C" fn finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.finalize()));
}

pub(super) extern "C" fn get_errno(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let address = errno_address(cpu)?;
        let mut bytes = [0; 4];
        if !read(address, &mut bytes, cpu)? {
            return Err(BootFault::Memory {
                detail: memory::Error::Unreadable {
                    addr: address,
                    size: 4,
                },
            });
        }
        Ok(u64::from(u32::from_le_bytes(bytes)))
    });
}

pub(super) extern "C" fn set_errno(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let value = cpu.x[0] as u32;
        let address = errno_address(cpu)?;
        if !write(address, &value.to_le_bytes(), cpu)? {
            return Err(BootFault::Memory {
                detail: memory::Error::NotWritable {
                    addr: address,
                    size: 4,
                },
            });
        }
        Ok(0)
    });
}

pub(super) extern "C" fn ssl_initialize(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        let state = shared();
        let result = state
            .ssl
            .lock()
            .map_err(|_| BootFault::Poisoned {
                what: "offline SSL",
            })?
            .initialize();
        Ok(u64::from(result.0))
    });
}

pub(super) extern "C" fn ssl_finalize(cpu: *mut cpu::Cpu) {
    run(cpu, |_| {
        let state = shared();
        let result = state
            .ssl
            .lock()
            .map_err(|_| BootFault::Poisoned {
                what: "offline SSL",
            })?
            .finalize();
        Ok(u64::from(result.0))
    });
}

pub(super) extern "C" fn environment(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let mut identifier = [0; ipc::offline_network::ENVIRONMENT_IDENTIFIER_LEN];
        let result = ipc::offline_network::environment_identifier(Some(&mut identifier));
        // This failure path clears only valid output, never inventing an environment.
        let _ = write(cpu.x[0], &identifier, cpu)?;
        Ok(u64::from(result.0))
    });
}
