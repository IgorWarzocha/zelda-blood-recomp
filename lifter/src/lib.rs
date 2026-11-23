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
//! The `native` compiler-tool feature adds reachable-region discovery and
//! direct Cranelift object emission. NSO preparation and continuation-aware
//! entry selection belong to `compiled-guest/tools/native_regions.py`.

#![deny(unsafe_code)]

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
#[cfg(feature = "native")]
pub mod native;
mod place;
mod regs;
#[allow(unsafe_code)]
pub mod runtime;
mod simd;

pub use asm::emit_asm_batch;
pub use bits::hx;
pub use decode::lift_or_trap;
pub use error::{FlagError, PlaceError, RegError, Unsupported};
pub use flags::{FlagKind, FlagPlan, flag_effect, plan_flags};
pub use flow::successors;
pub use guest_fn::CalleeSavedTrust;
pub use insn::{AsmInsn, GuestGpr, Insn, Lifter, SimdLowering};
pub use layout::{GuestAddr, LayoutEntry, ModuleLayout, ModuleName};
pub use place::{ModuleBytes, image_size, place_modules};
pub use regs::{LOCALS, RELOAD, RELOAD_CALL, RegPlan, SP, SPILL, plan_regs};
