//! Resume the newest live setjmp site (`rt_guest_longjmp`).

use std::convert::Infallible;

use crate::head::{load_head, store_head};
use crate::node::load_site;
use crate::record::{GuestJumpChain, GuestPc, GuestSp, HostContinuation, JumpError};

/// `rt_guest_longjmp`.
///
/// Walk newest first. The first node whose pc and sp match becomes the head,
/// which discards newer registrations and leaves the match in place. Resume
/// that node's host buffer with value 1 and do not return. No match is
/// [`JumpError::NoLiveContinuation`]. A hit does not produce a value, so the
/// success type is [`Infallible`].
///
/// The C runtime calls `rt_fatal` on a miss. This function returns that miss
/// instead, with the same diagnostic text.
///
/// # Safety
///
/// `chain` must be empty or an acyclic list of live, initialized
/// [`GuestJump`](crate::GuestJump) nodes, with no Rust reference aliasing them
/// during the call. On a match, that node's [`HostContinuation`] must be a
/// `jmp_buf` filled by `setjmp` in a frame that is still live. Resuming it
/// abandons every frame between that `setjmp` and this call without running
/// destructors.
// Out of line so the head store is committed before the host `longjmp`.
#[inline(never)]
pub unsafe fn longjmp(
    chain: &mut GuestJumpChain,
    pc: GuestPc,
    sp: GuestSp,
) -> Result<Infallible, JumpError> {
    let mut cursor = load_head(chain);
    while let Some(current) = cursor {
        let (host, previous, node_pc, node_sp) = unsafe { load_site(current) };
        if node_pc == pc && node_sp == sp {
            // Discard registrations in the native frames being unwound. The
            // target remains live, so the guest may longjmp to it again.
            store_head(chain, Some(current));
            unsafe { resume_host(host) };
        }
        cursor = previous;
    }
    Err(JumpError::NoLiveContinuation { pc, sp })
}

/// Resume `host` with value 1. libc `longjmp` does not return.
///
/// # Safety
///
/// `host` must be a `jmp_buf` filled by `setjmp` in a frame that is still live.
unsafe fn resume_host(host: HostContinuation) -> ! {
    unsafe { host_longjmp(host.as_ptr(), 1) }
}

unsafe extern "C" {
    #[link_name = "longjmp"]
    fn host_longjmp(env: *mut (), val: i32) -> !;
}
