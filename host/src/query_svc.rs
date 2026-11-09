//! `QueryMemory` (SVC 0x06).
//!
//! The kernel routes the call. This writes the Horizon record at `x0` and
//! returns success in `x0`, with the page-info word in `x1`.

use kernel::Registers;
use memory::{GuestAddr, MemoryInfo};

use crate::active;
use crate::fault::BootFault;

pub(crate) fn answer(regs: &mut Registers) -> Result<(), BootFault> {
    let info_out = regs.x[0];
    let addr = regs.x[2];
    let mut info = active::with_space(|space| space.query(GuestAddr::new(addr)))
        .map_err(|_| BootFault::Lift { pc: addr })?;
    let kernel = active::with_rest(|rest| rest.kernel);
    if kernel.is_null() {
        return Err(BootFault::Lift { pc: regs.pc });
    }
    // SAFETY: the active boot owns the kernel, and the map guard has ended.
    let view = unsafe { &*kernel }.finish_query(
        addr,
        kernel::QueryView {
            base: info.base.get(),
            size: info.size,
            state: info.state as u32,
            perm: info.perm as u32,
        },
    );
    info.base = GuestAddr::new(view.base);
    info.size = view.size;
    if view.state == memory::MemoryState::Stack as u32 {
        info.state = memory::MemoryState::Stack;
        info.perm = memory::Permission::ReadWrite;
        info.attr = memory::MemoryAttr::NONE;
    }
    if info_out != 0 {
        active::with_space(|space| space.write(GuestAddr::new(info_out), &record(&info)))
            .map_err(|detail| BootFault::Memory { detail })?;
    }
    regs.x[0] = 0;
    regs.x[1] = 0;
    Ok(())
}

fn record(info: &MemoryInfo) -> [u8; 0x28] {
    let mut out = [0u8; 0x28];
    out[0..8].copy_from_slice(&info.base.get().to_le_bytes());
    out[8..16].copy_from_slice(&info.size.to_le_bytes());
    out[16..20].copy_from_slice(&(info.state as u32).to_le_bytes());
    out[20..24].copy_from_slice(&info.attr.get().to_le_bytes());
    out[24..28].copy_from_slice(&(info.perm as u32).to_le_bytes());
    out[28..32].copy_from_slice(&info.ipc.to_le_bytes());
    out[32..36].copy_from_slice(&info.device.to_le_bytes());
    out
}
