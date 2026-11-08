//! The `Cpu.guest_jumps` word.
//!
//! Every load and store of the chain head goes through this module. The
//! accesses are volatile, matching `volatile struct RtGuestJump *guest_jumps`.
//! [`JumpBase::at_entry`] is the load generated code saves on frame entry.
//! [`restore`] is the store it writes on return.

use std::ptr::{self, NonNull};

use crate::record::{GuestJump, GuestJumpChain, JumpBase};

pub(crate) fn load_head(chain: &GuestJumpChain) -> Option<NonNull<GuestJump>> {
    // `head` is live and aligned for this borrow. Every bit pattern of
    // `Option<NonNull<_>>` is a valid value.
    unsafe { ptr::read_volatile(ptr::addr_of!(chain.head)) }
}

pub(crate) fn store_head(chain: &mut GuestJumpChain, head: Option<NonNull<GuestJump>>) {
    // Exclusive borrow of an aligned `head`. The value written is a valid
    // `Option<NonNull<_>>`.
    unsafe { ptr::write_volatile(ptr::addr_of_mut!(chain.head), head) }
}

impl JumpBase {
    /// Volatile load of the live head, matching `jump_base = c->guest_jumps`.
    pub fn at_entry(chain: &GuestJumpChain) -> Self {
        Self {
            head: load_head(chain),
        }
    }
}

/// Restore the chain head saved at frame entry.
///
/// Generated code does this on return (`c->guest_jumps = jump_base`). The
/// assignment leaves nodes in the returning frame unlinked because the head
/// no longer points at them. Their fields are not cleared. The store is
/// volatile so it is still emitted in a frame that has called `setjmp`.
pub fn restore(chain: &mut GuestJumpChain, base: JumpBase) {
    store_head(chain, base.head);
}
