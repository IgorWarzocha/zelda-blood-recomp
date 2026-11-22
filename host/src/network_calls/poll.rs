use ipc::offline_network::{Errno, POLL_MAX, PollFd};

use super::{error, finish, read, run, shared, writable, write};
use crate::active;

pub(super) extern "C" fn poll(cpu: *mut cpu::Cpu) {
    run(cpu, |cpu| {
        let (address, count, timeout) = (cpu.x[0], cpu.x[1], cpu.x[2] as i32);
        if count > POLL_MAX as u64 || (address == 0 && count != 0) {
            return finish(cpu, error(Errno::Inval));
        }
        let mut bytes = vec![0; count as usize * 8];
        if count != 0 && (!writable(address, bytes.len()) || !read(address, &mut bytes, cpu)?) {
            return finish(cpu, error(Errno::Fault));
        }
        let fds = bytes
            .chunks_exact(8)
            .map(|fd| PollFd {
                fd: i32::from_le_bytes(fd[..4].try_into().unwrap()),
                events: u16::from_le_bytes(fd[4..6].try_into().unwrap()),
                revents: 0,
            })
            .collect();
        let state = shared();
        let mut operation = match state.network.begin_poll(fds, timeout) {
            Ok(operation) => operation,
            Err(result) => return finish(cpu, result),
        };
        let result = match state.network.try_poll(&mut operation) {
            Some(result) => result,
            None => {
                let workers = active::with_rest(|rest| rest.workers.clone());
                workers.wait_host_external(
                    cpu,
                    state.network.progress(),
                    operation.deadline(),
                    || Ok(state.network.try_poll(&mut operation)),
                )?
            }
        };
        // Revalidate after sleeping; a guest unmap becomes EFAULT, not a host fault.
        if count != 0 && !writable(address, bytes.len()) {
            return finish(cpu, error(Errno::Fault));
        }
        for (index, fd) in operation.fds().iter().enumerate() {
            if !write(
                address + index as u64 * 8 + 6,
                &fd.revents.to_le_bytes(),
                cpu,
            )? {
                return finish(cpu, error(Errno::Fault));
            }
        }
        finish(cpu, result)
    });
}
