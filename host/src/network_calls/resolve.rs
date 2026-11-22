use ipc::offline_network::{AI_FAULT, GuestMut};

use super::{fault, finish, run, shared, write};

pub(super) extern "C" fn socket(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.socket()));
}

pub(super) extern "C" fn not_socket(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        finish(cpu, shared().network.not_socket(cpu.x[0] as i32))
    });
}

pub(super) extern "C" fn getaddrinfo(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let mut output = None;
        let result = shared().network.getaddrinfo(GuestMut::Mapped(&mut output));
        if !write(cpu.x[3], &0u64.to_le_bytes(), cpu)? {
            return Ok(AI_FAULT as u64);
        }
        Ok(result as u64)
    });
}

pub(super) extern "C" fn freeaddrinfo(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        shared()
            .network
            .freeaddrinfo(cpu.x[0])
            .map_err(|_| fault("socket: FreeAddrInfo pointer not allocated by offline resolver"))?;
        Ok(0)
    });
}

pub(super) extern "C" fn resolver_option(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| finish(cpu, shared().network.resolver_option()));
}
