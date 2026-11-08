//! Memory supervisor calls other than `QueryMemory`.
//!
//! The kernel routes them. Each call maps, unmaps, or updates only the range
//! in its registers and returns that call's result.

use kernel::Registers;
use memory::{GuestAddr, MemoryAttr, Permission};

use crate::active;
use crate::fault::BootFault;

pub(crate) fn answer(regs: &mut Registers, imm: u32) -> Result<(), BootFault> {
    let result = match imm {
        0x01 => heap(regs)?,
        0x02 => permission(regs)?,
        0x03 => attribute(regs)?,
        0x04 => moved(regs, false)?,
        0x05 => moved(regs, true)?,
        0x2c => physical(regs, false)?,
        0x2d => physical(regs, true)?,
        _ => return Ok(()),
    };
    regs.x[0] = u64::from(result);
    Ok(())
}

fn heap(regs: &mut Registers) -> Result<u32, BootFault> {
    let out = regs.x[0];
    let size = regs.x[1];
    match active::with_space(|space| space.set_heap_size(size)) {
        Ok(base) => {
            let bytes = base.get().to_le_bytes();
            active::with_space(|space| space.write(GuestAddr::new(out), &bytes))
                .map_err(|_| BootFault::Lift { pc: out })?;
            Ok(0)
        }
        Err(memory::Error::HeapSize(result)) => Ok(result.get()),
        Err(_) => Err(BootFault::Lift { pc: out }),
    }
}

fn permission(regs: &mut Registers) -> Result<u32, BootFault> {
    let Some(perm) = perm(regs.x[2]) else {
        return Ok(memory::SvcResult::INVALID_NEW_PERMISSION.get());
    };
    guest(regs.x[0], |space| {
        space.set_permission(GuestAddr::new(regs.x[0]), regs.x[1], perm)
    })
}

fn attribute(regs: &mut Registers) -> Result<u32, BootFault> {
    guest(regs.x[0], |space| {
        space.set_attribute(
            GuestAddr::new(regs.x[0]),
            regs.x[1],
            MemoryAttr::new(regs.x[2] as u32),
            MemoryAttr::new(regs.x[3] as u32),
        )
    })
}

fn moved(regs: &mut Registers, unmap: bool) -> Result<u32, BootFault> {
    let dst = GuestAddr::new(regs.x[0]);
    let src = GuestAddr::new(regs.x[1]);
    let size = regs.x[2];
    guest(regs.x[0], |space| {
        if unmap {
            space.unmap(dst, src, size)
        } else {
            space.map(dst, src, size)
        }
    })
}

fn physical(regs: &mut Registers, unmap: bool) -> Result<u32, BootFault> {
    let addr = GuestAddr::new(regs.x[0]);
    let size = regs.x[1];
    guest(regs.x[0], |space| {
        if unmap {
            space.unmap_physical(addr, size)
        } else {
            space.map_physical(addr, size)
        }
    })
}

fn perm(raw: u64) -> Option<Permission> {
    Some(match raw as u32 {
        0 => Permission::None,
        1 => Permission::Read,
        3 => Permission::ReadWrite,
        5 => Permission::ReadExecute,
        _ => return None,
    })
}

fn guest(
    addr: u64,
    body: impl FnOnce(&mut memory::AddressSpace) -> Result<memory::SvcResult, memory::Error>,
) -> Result<u32, BootFault> {
    match active::with_space(body) {
        Ok(result) => Ok(result.get()),
        Err(_) => Err(BootFault::Lift { pc: addr }),
    }
}
