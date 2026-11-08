//! Guest CPU core.
//!
//! Register file, NZCV, integer and FP helpers, and the AdvSIMD views used by
//! recompiled code. Layout and results follow `runtime/cpu.h`, `runtime/simd.h`,
//! and `runtime/simd_fp.h` (LAS Recomp, MIT, Copyright (c) 2026 Peiikai).
//!
//! Host services (`rt_dispatch`, `rt_svc`, ticks, PAC) stay in their own crates.
//! Cumulative FPSR flags are not updated.

mod atomic;
mod bits;
mod convert;
mod crypto;
mod exclusive;
mod flag_local;
mod flags;
mod fp_arith;
mod fp_class;
mod fp_estimate;
mod fp_format;
mod fp_int;
mod fp_vec;
mod ldst;
mod mem;
mod simd;
mod simd_int;
mod simd_sat;
mod simd_scan;
mod simd_view;
mod state;
mod tables;

pub use atomic::*;
pub use bits::*;
pub use convert::*;
pub use crypto::*;
pub use exclusive::*;
pub use flag_local::*;
pub use flags::*;
pub use fp_arith::*;
pub use fp_estimate::*;
pub use fp_int::*;
pub use fp_vec::*;
pub use ldst::*;
pub use mem::*;
pub use simd::*;
pub use simd_int::*;
pub use simd_sat::*;
pub use simd_scan::*;
pub use simd_view::*;
pub use state::{Cpu, GuestFn, RtGuestJump};
