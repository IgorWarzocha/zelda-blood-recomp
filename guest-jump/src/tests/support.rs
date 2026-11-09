//! Fixtures for observing a guest jump chain without a generated frame.

use std::hint::black_box;
use std::ptr::NonNull;

use crate::{GuestJump, GuestJumpChain, GuestPc, GuestSp, HostContinuation};

/// Larger than glibc `jmp_buf` (200 bytes, align 8 on x86_64).
pub(crate) const HOST_BUF_BYTES: usize = 4096;

#[repr(C, align(16))]
pub(crate) struct HostBuf {
    pub(crate) bytes: [u8; HOST_BUF_BYTES],
}

pub(crate) fn blank() -> GuestJump {
    GuestJump {
        host: HostContinuation::new(std::ptr::null_mut()),
        previous: None,
        pc: GuestPc::new(0),
        sp: GuestSp::new(0),
    }
}

/// Publish `node` with `host` as a pointer-sized address, plus `pc` and `sp`.
///
/// # Safety
///
/// `node` points at a live [`GuestJump`] that stays unmoved while it is linked.
pub(crate) unsafe fn link_site(
    chain: &mut GuestJumpChain,
    node: *mut GuestJump,
    host: usize,
    pc: u64,
    sp: u64,
) {
    let jump = unsafe { NonNull::new_unchecked(node) };
    unsafe {
        crate::link(
            chain,
            jump,
            HostContinuation::new(host as *mut ()),
            GuestPc::new(pc),
            GuestSp::new(sp),
        );
    }
}

pub(crate) fn chain_words(chain: &GuestJumpChain) -> Vec<(u64, u64, usize)> {
    let mut out = Vec::new();
    let mut cursor = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(chain.head)) };
    for _ in 0..8 {
        let Some(node) = cursor else {
            return out;
        };
        let site = node.as_ptr();
        unsafe {
            let pc = std::ptr::read_volatile(std::ptr::addr_of!((*site).pc)).get();
            let sp = std::ptr::read_volatile(std::ptr::addr_of!((*site).sp)).get();
            let host = std::ptr::read_volatile(std::ptr::addr_of!((*site).host)).as_ptr() as usize;
            cursor = std::ptr::read_volatile(std::ptr::addr_of!((*site).previous));
            out.push((pc, sp, host));
        }
    }
    panic!("guest jump chain is cyclic");
}

pub(crate) fn previous_ptr(node: &GuestJump) -> Option<NonNull<GuestJump>> {
    unsafe { std::ptr::read_volatile(std::ptr::addr_of!(node.previous)) }
}

unsafe extern "C" {
    #[link_name = "setjmp"]
    fn host_setjmp(env: *mut ()) -> i32;
}

/// Direct return is 0. A resume returns the value passed to `longjmp`.
///
/// This calls the `setjmp` symbol. The generated C frame uses the `setjmp`
/// macro, which is `_setjmp` on glibc and does not save the signal mask.
/// `longjmp` resumes either buffer.
#[inline(never)]
pub(crate) fn on_setjmp(buf: *mut (), on_zero: impl FnOnce()) -> i32 {
    let rc = unsafe { host_setjmp(black_box(buf)) };
    if black_box(rc) == 0 {
        on_zero();
    }
    rc
}
