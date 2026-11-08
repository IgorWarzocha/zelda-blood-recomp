//! Volatile field access for one [`GuestJump`](crate::GuestJump).
//!
//! The C node is `volatile RtGuestJump`. These loads and stores keep the host
//! buffer, `previous`, pc, and sp in memory across a host `longjmp`.

use std::ptr::{self, NonNull};

use crate::record::{GuestJump, GuestPc, GuestSp, HostContinuation};

/// # Safety
///
/// `node` points at a live [`GuestJump`] with an initialized `previous` field.
pub(crate) unsafe fn previous_of(node: NonNull<GuestJump>) -> Option<NonNull<GuestJump>> {
    unsafe { ptr::read_volatile(ptr::addr_of!((*node.as_ptr()).previous)) }
}

/// # Safety
///
/// `node` points at a live [`GuestJump`].
pub(crate) unsafe fn set_previous(node: NonNull<GuestJump>, previous: Option<NonNull<GuestJump>>) {
    unsafe { ptr::write_volatile(ptr::addr_of_mut!((*node.as_ptr()).previous), previous) }
}

/// # Safety
///
/// `node` points at a live [`GuestJump`] that this call may write.
pub(crate) unsafe fn store_site(
    node: NonNull<GuestJump>,
    host: HostContinuation,
    previous: Option<NonNull<GuestJump>>,
    pc: GuestPc,
    sp: GuestSp,
) {
    let site = node.as_ptr();
    unsafe {
        // Same order as `rt_guest_jump_link`: host, previous, pc, sp.
        ptr::write_volatile(ptr::addr_of_mut!((*site).host), host);
        ptr::write_volatile(ptr::addr_of_mut!((*site).previous), previous);
        ptr::write_volatile(ptr::addr_of_mut!((*site).pc), pc);
        ptr::write_volatile(ptr::addr_of_mut!((*site).sp), sp);
    }
}

/// # Safety
///
/// `node` points at a live initialized [`GuestJump`].
pub(crate) unsafe fn load_site(
    node: NonNull<GuestJump>,
) -> (
    HostContinuation,
    Option<NonNull<GuestJump>>,
    GuestPc,
    GuestSp,
) {
    let site = node.as_ptr();
    unsafe {
        (
            ptr::read_volatile(ptr::addr_of!((*site).host)),
            ptr::read_volatile(ptr::addr_of!((*site).previous)),
            ptr::read_volatile(ptr::addr_of!((*site).pc)),
            ptr::read_volatile(ptr::addr_of!((*site).sp)),
        )
    }
}
