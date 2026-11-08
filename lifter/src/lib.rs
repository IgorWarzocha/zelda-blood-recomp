//! AArch64 lifter for the Zelda recompilation.
//!
//! One word becomes the C statement, branch, or asm operand that
//! `recomp/lifter.py` and `recomp/simd_c.py` emit. Register and flag plans
//! rewrite that C the way `recomp/regs.py` and `recomp/flags.py` do. Module
//! bases come from [`layout::place`] after the NSO image size is rounded.
//!
//! Integer, branch, and load/store lowering follows LAS Recomp (MIT,
//! Copyright (c) 2026 Peiikai), as adapted in the Python lifter.
//!
//! This crate does not decompress an NSO, discover functions, resolve jump
//! tables, apply patches, or write chunked C files.

#![forbid(unsafe_code)]

mod asm;
mod bits;
mod branch;
mod decode;
mod dp_imm;
mod dp_reg;
mod error;
mod flags;
mod flow;
mod gpr;
mod insn;
mod ldst;
mod ldst_excl;
mod place;
mod regs;
mod simd;

pub use asm::emit_asm_batch;
pub use bits::hx;
pub use decode::lift_or_trap;
pub use error::{FlagError, PlaceError, RegError, Unsupported};
pub use flags::{flag_effect, plan_flags, FlagKind, FlagPlan};
pub use flow::successors;
pub use guest_fn::CalleeSavedTrust;
pub use insn::{AsmInsn, GuestGpr, Insn, Lifter, SimdLowering};
pub use layout::{GuestAddr, LayoutEntry, ModuleLayout, ModuleName};
pub use place::{image_size, place_modules, ModuleBytes};
pub use regs::{plan_regs, RegPlan, LOCALS, RELOAD, RELOAD_CALL, SP, SPILL};
