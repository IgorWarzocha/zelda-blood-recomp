//! `ConnectToNamedPort` (SVC 0x1F).
//!
//! The kernel routes the call. `sm:` is the service manager. A missing port
//! returns the not-found result the sdk compares before it retries.

use kernel::Registers;
use memory::GuestAddr;

use crate::active;
use crate::fault::BootFault;

/// Host-owned `sm:` session. Outside the kernel handle slots.
pub(crate) const SM_SESSION: u64 = 0x2001;
const NOT_FOUND: u64 = 0xf201;
const NAME_LEN: usize = 12;

pub(crate) fn answer(regs: &mut Registers) -> Result<(), BootFault> {
    let mut raw = [0u8; NAME_LEN];
    active::with_space(|space| space.read(GuestAddr::new(regs.x[1]), &mut raw))
        .map_err(|_| BootFault::Lift { pc: regs.x[1] })?;
    let end = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
    let name = std::str::from_utf8(&raw[..end]).unwrap_or("");
    if name == "sm:" {
        regs.x[0] = 0;
        regs.x[1] = SM_SESSION;
    } else {
        regs.x[0] = NOT_FOUND;
        regs.x[1] = 0;
    }
    Ok(())
}
