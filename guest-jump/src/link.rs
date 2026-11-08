//! Publish one setjmp site on the CPU chain (`rt_guest_jump_link`).

use std::ptr::NonNull;

use crate::head::{load_head, store_head};
use crate::node::{previous_of, set_previous, store_site};
use crate::record::{GuestJump, GuestJumpChain, GuestPc, GuestSp, HostContinuation};

/// `rt_guest_jump_link`.
///
/// Re-executing the same site unlinks that node, then publishes it at the
/// head with `host`, `pc`, and `sp`. `sp` is the CPU stack pointer at the link.
///
/// # Safety
///
/// `jump` must point at a live [`GuestJump`] that stays unmoved for as long as
/// it remains linked. Derive it from the node's place, for example with
/// `addr_of_mut!`, and do not use a Rust reference to that node while it is
/// linked. `chain` must be empty or an acyclic list of such nodes. Every node
/// already on the chain has its fields initialized. No Rust reference may
/// alias `jump` or any node on the chain for this call.
// Out of line so a caller's `setjmp` cannot sink these stores below itself.
#[inline(never)]
pub unsafe fn link(
    chain: &mut GuestJumpChain,
    jump: NonNull<GuestJump>,
    host: HostContinuation,
    pc: GuestPc,
    sp: GuestSp,
) {
    // Re-executing the same setjmp site replaces its earlier registration.
    let mut cursor = load_head(chain);
    let mut predecessor: Option<NonNull<GuestJump>> = None;
    while let Some(current) = cursor {
        if current == jump {
            let rest = unsafe { previous_of(current) };
            match predecessor {
                Some(pred) => unsafe { set_previous(pred, rest) },
                None => store_head(chain, rest),
            }
            break;
        }
        predecessor = Some(current);
        cursor = unsafe { previous_of(current) };
    }

    let published = load_head(chain);
    unsafe { store_site(jump, host, published, pc, sp) };
    store_head(chain, Some(jump));
}
