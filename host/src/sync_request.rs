//! `SendSyncRequest` (SVC 0x21).
//!
//! The kernel routes the call. The `sm:` session's command buffer is the
//! thread-local region. Completion clears the result word the sdk checks at
//! offset 8 and returns success.

use kernel::Registers;

use crate::fault::BootFault;
use crate::named_port::SM_SESSION;

pub(crate) fn answer(regs: &mut Registers, tpidrro: u64) -> Result<(), BootFault> {
    if regs.x[0] != SM_SESSION {
        return Ok(());
    }
    if crate::guest_words::in_kernel(tpidrro) {
        let _ = crate::guest_words::write(tpidrro.wrapping_add(8), &0u32.to_le_bytes());
    }
    regs.x[0] = 0;
    Ok(())
}
