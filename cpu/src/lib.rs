//! Guest CPU core.
//!
//! Register file, NZCV, integer and FP helpers, and the AdvSIMD views used by
//! recompiled code. Layout and results follow `runtime/cpu.h`, `runtime/simd.h`,
//! and `runtime/simd_fp.h` (LAS Recomp, MIT, Copyright (c) 2026 Peiikai).
//!
//! Host services (`rt_dispatch`, `rt_svc`, ticks, PAC) stay in their own crates.
//! Cumulative FPSR flags are not updated.

mod bits;
mod convert;
mod crypto;
mod flags;
mod fp;
mod ldst;
mod mem;
mod simd;
mod simd_int;
mod state;
mod tables;

pub use bits::*;
pub use convert::*;
pub use crypto::*;
pub use flags::*;
pub use fp::*;
pub use ldst::*;
pub use mem::*;
pub use simd::*;
pub use simd_int::*;
pub use state::{Cpu, GuestFn, RtGuestJump};
