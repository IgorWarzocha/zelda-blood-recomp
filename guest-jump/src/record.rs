//! Registration records a generated frame shares with the runtime.
//!
//! The node lives in the frame. The chain head lives on the CPU. The `head`
//! module loads and stores that head. [`crate::link`] and [`crate::longjmp`]
//! publish and resume nodes.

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
/// volatile for that reason, and this crate reads and writes the fields that
/// way.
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
///
/// [`crate::link`], [`crate::longjmp`], [`crate::restore`], and
/// [`JumpBase::at_entry`] load and store [`Self::head`] with volatile accesses.
/// A [`JumpBase`] taken before `setjmp` is the entry snapshot. Do not reuse one
/// taken across `setjmp` as the live head.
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

/// Why a guest longjmp did not resume a frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JumpError {
    /// No live registration has this pc and sp. The C runtime calls `rt_fatal`
    /// with the same text. This crate returns the miss so the caller owns that
    /// fatal policy.
    NoLiveContinuation { pc: GuestPc, sp: GuestSp },
}

impl fmt::Display for JumpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
