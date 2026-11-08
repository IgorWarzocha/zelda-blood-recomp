//! Guest CPU core types.
//!
//! Register file, function-local flags, and the SIMD views and opcode kinds used
//! by recompiled code. Layout and numbers follow `runtime/cpu.h` and `runtime/simd.h`
//! (LAS Recomp, MIT, Copyright (c) 2026 Peiikai). `runtime/simd_fp.h` adds no types.
//!
//! Instruction behavior is left for a later port.

mod flags;
mod simd;
mod state;

pub use flags::{Cond, Flags};
pub use simd::{Fop, Lop, Simd, Vf32, Vf64, Vs16, Vs32, Vs64, Vs8, Vu16, Vu32, Vu64, Vu8, LOP_U};
pub use state::{Cpu, GuestFn, RtGuestJump};
