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
//!
//! [`link`], [`longjmp`], and [`restore`] load and store the chain with
//! volatile accesses. That matches the `volatile` qualifiers on `RtGuestJump`
//! and `Cpu.guest_jumps`, which keep a registration defined across the host
//! jump back to `setjmp`.

mod head;
mod link;
mod longjmp;
mod node;
mod record;

#[cfg(test)]
mod tests;

pub use head::restore;
pub use link::link;
pub use longjmp::longjmp;
pub use record::{
    GuestJump, GuestJumpChain, GuestPc, GuestSp, HostContinuation, JumpBase, JumpError,
};
