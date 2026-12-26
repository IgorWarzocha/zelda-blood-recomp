//! Guest CPU core.
//!
//! Register file, NZCV, integer and FP helpers, and the AdvSIMD views used by
//! recompiled code (`state.rs`, `flags.rs`, `convert.rs`, `fp_*.rs`, `simd*.rs`,
//! `tables.rs`). Layout and results follow `runtime/cpu.h`, `runtime/simd.h`,
//! and `runtime/simd_fp.h` (LAS Recomp, MIT, Copyright (c) 2026 Peiikai; full
//! licence text in `compiled-guest/codegen/LICENSE-LAS-Recomp`).
//!
//! Host services (`rt_dispatch`, `rt_svc`, ticks, PAC) stay in their own crates.
//! Cumulative FPSR flags are not updated.

mod bits;
mod convert;
mod crypto;
mod exclusive;
mod flags;
mod fp_arith;
mod fp_estimate;
mod fp_format;
mod fp_int;
mod mem;
mod simd;
mod simd_int;
mod state;
mod tables;

pub use bits::*;
pub use convert::*;
pub use crypto::*;
pub use exclusive::*;
pub use flags::*;
pub use fp_arith::*;
pub use fp_estimate::*;
pub use fp_int::*;
pub use mem::*;
pub use simd::*;
pub use simd_int::*;
pub use state::{Cpu, GuestFn, RtGuestJump};
