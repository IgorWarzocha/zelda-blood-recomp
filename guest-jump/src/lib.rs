//! Owns host-frame continuations for guest `setjmp` and `longjmp`.
//!
//! A generated frame that calls guest `setjmp` keeps a [`GuestJump`] node and
//! a host `jmp_buf` in that frame. [`link`] publishes the node on the CPU
//! chain. [`longjmp`] selects the live node for a guest pc and sp and resumes
//! its host buffer. [`restore`] writes back the chain head saved on entry to
//! that frame, which generated code does on return.
//!
//! The lifted SDK owns the guest `jmp_buf` layout, PAC validation, register
//! restoration, and the nonzero result `longjmp` presents to `setjmp`.
//! `setjmp` itself runs in the generated frame.

use std::convert::Infallible;
use std::fmt;
use std::ptr::NonNull;

/// Guest program counter. Longjmp matches this against the registration.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestPc(u64);

impl GuestPc {
    pub const fn new(pc: u64) -> Self {
        Self(pc)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Guest stack pointer captured from `Cpu.sp` when a site is linked.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestSp(u64);

impl GuestSp {
    pub const fn new(sp: u64) -> Self {
        Self(sp)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Host `jmp_buf` filled by `setjmp` in one generated frame.
///
/// Resume is `longjmp` of this buffer with value 1. This crate does not call
/// `setjmp`, and it does not modify the buffer after that call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostContinuation {
    buf: *mut (),
}

impl HostContinuation {
    /// `buf` points at the `jmp_buf` of the registering frame.
    pub const fn new(buf: *mut ()) -> Self {
        Self { buf }
    }

    pub const fn as_ptr(self) -> *mut () {
        self.buf
    }
}

/// One native frame registered for a guest `setjmp` site (`RtGuestJump`).
///
/// The node lives in the generated frame. Its address is the site. Linking
/// that same address again replaces the earlier registration. `previous` is
/// the older registration. The pc stored here is the return address of the
/// call (the `bl` site plus 4), which generated code also writes to `x30`.
///
/// Another `setjmp` may re-register a site and change this metadata. The pc
/// and sp must stay defined across `longjmp`. The C runtime marks the node
/// volatile for that reason.
#[derive(Debug, Eq, PartialEq)]
pub struct GuestJump {
    pub host: HostContinuation,
    pub previous: Option<NonNull<GuestJump>>,
    pub pc: GuestPc,
    pub sp: GuestSp,
}

/// `Cpu.guest_jumps`: the newest live registration, or none.
///
/// The C runtime marks this head volatile. A resume must observe the
/// registrations published by the frame `longjmp` returns to.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GuestJumpChain {
    pub head: Option<NonNull<GuestJump>>,
}

/// Chain head captured on entry to a generated frame that contains a `setjmp` site.
///
/// Generated code saves this before any link in the frame and writes it back
/// on return (`c->guest_jumps = jump_base`). That drop does not run on the
/// `longjmp` path. The matched registration stays live so the guest can jump
/// to it again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JumpBase {
    pub head: Option<NonNull<GuestJump>>,
}

impl JumpBase {
    pub const fn at_entry(chain: GuestJumpChain) -> Self {
        Self { head: chain.head }
    }
}

/// Why a guest-jump operation did not finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JumpError {
    /// Linking, resuming, or restoring is not implemented.
    NotImplemented,
    /// No live registration has this pc and sp. The C runtime calls `rt_fatal`.
    NoLiveContinuation { pc: GuestPc, sp: GuestSp },
}

impl fmt::Display for JumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JumpError::NotImplemented => write!(f, "guest jump handling is not implemented"),
            JumpError::NoLiveContinuation { pc, sp } => write!(
                f,
                "guest longjmp: no live continuation at {:#x} with sp {:#x}",
                pc.get(),
                sp.get(),
            ),
        }
    }
}

impl std::error::Error for JumpError {}

/// `rt_guest_jump_link`.
///
/// Re-executing the same site unlinks that node, then publishes it at the
/// head with `host`, `pc`, and `sp`. `sp` is the CPU stack pointer at the link.
///
/// Stub: does not walk or modify the chain.
pub fn link(
    chain: &mut GuestJumpChain,
    jump: NonNull<GuestJump>,
    host: HostContinuation,
    pc: GuestPc,
    sp: GuestSp,
) -> Result<(), JumpError> {
    let _ = (chain, jump, host, pc, sp);
    Err(JumpError::NotImplemented)
}

/// `rt_guest_longjmp`.
///
/// Walk newest first. The first node whose pc and sp match becomes the head,
/// which discards newer registrations and leaves the match in place. Resume
/// that node's host buffer with value 1 and do not return. No match is
/// [`JumpError::NoLiveContinuation`].
///
/// Stub: does not walk the chain or resume a frame. A hit does not return a
/// value, so success is [`Infallible`].
pub fn longjmp(
    chain: &mut GuestJumpChain,
    pc: GuestPc,
    sp: GuestSp,
) -> Result<Infallible, JumpError> {
    let _ = (chain, pc, sp);
    Err(JumpError::NotImplemented)
}

/// Restore the chain head saved at frame entry.
///
/// Stub: does not write `chain`. The finished operation assigns `base` back
/// onto the chain and leaves the nodes in the returning frame unlinked.
pub fn restore(chain: &mut GuestJumpChain, base: JumpBase) -> Result<(), JumpError> {
    let _ = (chain, base);
    Err(JumpError::NotImplemented)
}
