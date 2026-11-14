//! Guest SVC buffers and registers around the process-owned IPC transport.

use kernel::Registers;
use memory::{ADDRESS_LIMIT, GuestAddr};
use std::time::Duration;

use crate::active;
use crate::fault::BootFault;

pub(crate) fn answer(regs: &mut Registers, tls: u64, imm: u32) -> Result<(), BootFault> {
    match imm {
        0x1f => connect(regs),
        0x21 => send(regs, tls, ipc::Handle(regs.x[0] as u32)),
        0x22 if regs.x[1] >= ipc::IPC_MSG_BYTES as u64 => {
            send(regs, regs.x[0], ipc::Handle(regs.x[2] as u32))
        }
        0x22 => {
            regs.x[0] = u64::from(ipc::ResultCode::INVALID_SIZE.0);
            Ok(())
        }
        0x15 => transfer(regs),
        _ => Err(BootFault::UnsupportedSvc { pc: regs.pc, imm }),
    }
}

fn transfer(regs: &mut Registers) -> Result<(), BootFault> {
    let (addr, size, perm) = (regs.x[1], regs.x[2], regs.x[3]);
    let invalid =
        if addr & 0xfff != 0 || addr.checked_add(size).is_none_or(|end| end > ADDRESS_LIMIT) {
            Some(ipc::ResultCode::INVALID_ADDRESS.0)
        } else if size == 0 || size & 0xfff != 0 {
            Some(ipc::ResultCode::INVALID_SIZE.0)
        } else if !matches!(perm, 0 | 1 | 3) {
            Some(memory::SvcResult::INVALID_NEW_PERMISSION.get())
        } else {
            None
        };
    if let Some(result) = invalid {
        regs.x[0] = u64::from(result);
        return Ok(());
    }
    let backed = active::with_space(|space| Ok(space.writable(GuestAddr::new(addr), size)))
        .map_err(|detail| BootFault::Memory { detail })?;
    if !backed {
        regs.x[0] = u64::from(ipc::ResultCode::INVALID_ADDRESS.0);
        return Ok(());
    }
    // As in runtime/ipc.c, in-process services borrow validated host-visible
    // memory, not a second virtual mapping. The process owns these pages;
    // Kernel CloseHandle retires the store's metadata through IpcClosed.
    // Audio consumes only the work-buffer description, never a retained pointer.
    let handle = with_store(|store, kernel| {
        store.create_transfer_memory(
            ipc::TransferMemory {
                addr,
                size,
                perm: perm as u32,
            },
            kernel,
        )
    })?;
    regs.x[0] = 0;
    regs.x[1] = u64::from(handle.0);
    Ok(())
}

fn connect(regs: &mut Registers) -> Result<(), BootFault> {
    let addr = regs.x[1];
    let name = active::with_space(|space| {
        let mut name = Vec::new();
        for offset in 0..ipc::PORT_NAME_LEN {
            let at = addr
                .checked_add(offset as u64)
                .filter(|&at| at < ADDRESS_LIMIT)
                .ok_or(memory::Error::Unreadable {
                    addr,
                    size: ipc::PORT_NAME_LEN as u64,
                })?;
            let mut byte = [0];
            space.read(GuestAddr::new(at), &mut byte)?;
            if byte[0] == 0 {
                return Ok(name);
            }
            name.push(byte[0]);
        }
        Err(memory::Error::Unreadable {
            addr,
            size: ipc::PORT_NAME_LEN as u64,
        })
    })
    .map_err(|detail| BootFault::Memory { detail })?;
    let name = std::str::from_utf8(&name).map_err(|_| BootFault::Ipc {
        detail: ipc::Error::Malformed("port name is not UTF-8"),
    })?;
    let handle = with_store(|store, kernel| store.connect_to_named_port(name, kernel))?;
    regs.x[0] = 0;
    regs.x[1] = u64::from(handle.0);
    Ok(())
}

fn send(regs: &mut Registers, addr: u64, handle: ipc::Handle) -> Result<(), BootFault> {
    let mut message = [0; ipc::IPC_MSG_BYTES];
    active::with_space(|space| {
        validate_writable(space, addr, message.len() as u64)?;
        space.read(GuestAddr::new(addr), &mut message)
    })
    .map_err(|detail| BootFault::Memory { detail })?;
    let result = send_sync(handle, &mut message, regs.pc)?;
    active::with_space(|space| space.write(GuestAddr::new(addr), &message))
        .map_err(|detail| BootFault::Memory { detail })?;
    regs.x[0] = u64::from(result.0);
    Ok(())
}

fn send_sync(
    handle: ipc::Handle,
    message: &mut [u8; ipc::IPC_MSG_BYTES],
    pc: u64,
) -> Result<ipc::ResultCode, BootFault> {
    loop {
        match with_store(|store, kernel| store.begin_sync(handle, message, kernel))? {
            ipc::SyncStep::Complete(result) => return Ok(result),
            ipc::SyncStep::Work(work) => {
                let away = leave_core(pc);
                // Accepted work must reach finish even if leaving the core
                // failed. Completion owns the original service and its refs.
                let completion = work.execute();
                let result =
                    with_store(|store, kernel| store.finish_sync(completion, message, kernel));
                return return_core(pc, away, result);
            }
            ipc::SyncStep::Wait(wait) => {
                let away = leave_core(pc)?;
                let workers = active::with_rest(|rest| rest.workers.clone());
                let result = (|| {
                    loop {
                        workers.check_stop(pc)?;
                        // The endpoint condvar supplies progress. This bound
                        // only allows foreign stop/window-close checks.
                        if wait
                            .wait_timeout(Duration::from_millis(50))
                            .map_err(|detail| BootFault::Ipc { detail })?
                        {
                            return Ok(());
                        }
                    }
                })();
                return_core(pc, Ok(away), result)?;
                // Revalidate the original saved request after the prior
                // endpoint response commits. A wake grants no service result.
            }
        }
    }
}

fn leave_core(pc: u64) -> Result<bool, BootFault> {
    let thread = active::with_rest(|rest| rest.thread);
    active::with_kernel(|kernel| {
        kernel
            .core_away(thread)
            .map_err(|detail| BootFault::Kernel { pc, detail })
    })
}

fn return_core<T>(
    pc: u64,
    away: Result<bool, BootFault>,
    result: Result<T, BootFault>,
) -> Result<T, BootFault> {
    let resumed = away.and_then(|away| {
        if !away {
            return Ok(());
        }
        let thread = active::with_rest(|rest| rest.thread);
        active::with_kernel(|kernel| {
            kernel
                .core_back(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })
        })
    });
    // Restore ownership on failure too, retaining the original service fault.
    // The shared SVC exit checkpoint admits guest execution after this returns.
    result.and_then(|value| resumed.map(|()| value))
}

fn validate_writable(
    space: &mut memory::AddressSpace,
    addr: u64,
    size: u64,
) -> Result<(), memory::Error> {
    if !space.writable(GuestAddr::new(addr), size) {
        return Err(memory::Error::NotWritable { addr, size });
    }
    Ok(())
}

pub(crate) fn drain_closed() -> Result<(), BootFault> {
    with_store(|store, kernel| {
        store.drain_closed(kernel);
        Ok(())
    })
}

fn with_store<R>(
    body: impl FnOnce(&mut ipc::SessionStore, &mut kernel::Kernel) -> Result<R, ipc::Error>,
) -> Result<R, BootFault> {
    // Kernel -> IPC is the process-wide lock order. Handlers must not call
    // guest code, acquire another kernel guard, or retain borrowed requests.
    // Deferred service work and endpoint waits run after both guards drop.
    let store = active::with_rest(|rest| rest.ipc.clone());
    active::with_kernel(|kernel| {
        let mut store = store
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "IPC" })?;
        body(&mut store, kernel).map_err(|detail| BootFault::Ipc { detail })
    })
}
