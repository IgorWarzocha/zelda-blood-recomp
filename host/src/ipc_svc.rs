//! Guest SVC buffers and registers around the process-owned IPC transport.

use kernel::Registers;
use memory::{ADDRESS_LIMIT, GuestAddr};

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
        // The store can retain transfer metadata, but guest ownership and
        // protection have not been integrated with the memory owner yet.
        0x15 => Err(BootFault::UnsupportedSvc { pc: regs.pc, imm }),
        _ => Err(BootFault::UnsupportedSvc { pc: regs.pc, imm }),
    }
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
    let result = with_store(|store, kernel| store.send_sync(handle, &mut message, kernel))?;
    active::with_space(|space| space.write(GuestAddr::new(addr), &message))
        .map_err(|detail| BootFault::Memory { detail })?;
    regs.x[0] = u64::from(result.0);
    Ok(())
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
    // Do not retain an active Rest borrow across a service handler.
    let (store, kernel) = active::with_rest(|rest| (rest.ipc.take(), rest.kernel));
    let Some(mut store) = store else {
        return Err(BootFault::Ipc {
            detail: ipc::Error::Fatal("IPC handler re-entered"),
        });
    };
    let result = if kernel.is_null() {
        Err(ipc::Error::Fatal("IPC has no active kernel"))
    } else {
        // SAFETY: active boot owns the kernel; no address-space guard is held.
        body(&mut store, unsafe { &mut *kernel })
    };
    active::with_rest(|rest| rest.ipc = Some(store));
    result.map_err(|detail| BootFault::Ipc { detail })
}
