//! Memory supervisor calls other than `QueryMemory`.
//!
//! The kernel routes them. Each call maps, unmaps, or updates only the range
//! in its registers and returns that call's result.

use kernel::Registers;
use memory::{GuestAddr, MemoryAttr, Permission};

use crate::active;
use crate::fault::BootFault;

pub(crate) fn answer(regs: &mut Registers, imm: u32) -> Result<(), BootFault> {
    // SetHeapSize, UnmapMemory and UnmapPhysicalMemory can discard freed pages
    // with madvise, which can run for milliseconds. UnmapMemory's stack move
    // also copies guest bytes. Heap growth and calls that change nothing use
    // this same wrapper. The virtual core is given up first. The address-space
    // lock is taken after that and stays held until the call finishes, so a
    // discarded range cannot be mapped again over pages still being dropped.
    // The SVC result is kept while the core returns.
    let discards = matches!(imm, 0x01 | 0x05 | 0x2d);
    let away = if discards {
        leave_core(regs.pc)?
    } else {
        false
    };
    let result = apply(regs, imm);
    if discards {
        finish_discard(regs.pc, away, result)
    } else {
        result
    }
}

fn apply(regs: &mut Registers, imm: u32) -> Result<(), BootFault> {
    let result = match imm {
        0x01 => heap(regs)?,
        0x02 => permission(regs)?,
        0x03 => attribute(regs)?,
        0x04 => moved(regs, false)?,
        0x05 => moved(regs, true)?,
        0x2c => physical(regs, false)?,
        0x2d => physical(regs, true)?,
        _ => return Err(BootFault::UnsupportedSvc { pc: regs.pc, imm }),
    };
    regs.x[0] = u64::from(result);
    Ok(())
}

fn leave_core(pc: u64) -> Result<bool, BootFault> {
    let thread = active::with_rest(|rest| rest.thread);
    active::with_kernel(|kernel| {
        kernel
            .core_away(thread)
            .map_err(|detail| BootFault::Kernel { pc, detail })
    })
}

fn finish_discard<T>(pc: u64, away: bool, result: Result<T, BootFault>) -> Result<T, BootFault> {
    let resumed = if away {
        let thread = active::with_rest(|rest| rest.thread);
        active::with_kernel(|kernel| {
            kernel
                .core_back(thread)
                .map_err(|detail| BootFault::Kernel { pc, detail })
        })
    } else {
        Ok(())
    };
    // Restore the core on failure too, retaining the original service fault.
    result.and_then(|value| resumed.map(|()| value))
}

fn heap(regs: &mut Registers) -> Result<u32, BootFault> {
    let size = regs.x[1];
    match active::with_space(|space| space.set_heap_size(size)) {
        Ok(base) => {
            // SVC 0x01 returns the base in x1; x0 is not an output pointer.
            regs.x[1] = base.get();
            Ok(0)
        }
        Err(memory::Error::HeapSize(result)) => Ok(result.get()),
        Err(detail) => Err(BootFault::Memory { detail }),
    }
}

fn permission(regs: &mut Registers) -> Result<u32, BootFault> {
    let Some(perm) = perm(regs.x[2]) else {
        return Ok(memory::SvcResult::INVALID_NEW_PERMISSION.get());
    };
    guest(|space| space.set_permission(GuestAddr::new(regs.x[0]), regs.x[1], perm))
}

fn attribute(regs: &mut Registers) -> Result<u32, BootFault> {
    guest(|space| {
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
    guest(|space| {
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
    guest(|space| {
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
    body: impl FnOnce(&mut memory::AddressSpace) -> Result<memory::SvcResult, memory::Error>,
) -> Result<u32, BootFault> {
    match active::with_space(body) {
        Ok(result) => Ok(result.get()),
        Err(detail) => Err(BootFault::Memory { detail }),
    }
}
