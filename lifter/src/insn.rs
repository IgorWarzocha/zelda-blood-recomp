//! One lifted instruction.
//!
//! `Op` and `Trap` carry C statements. Branches carry a target. `Asm` is one
//! FP/SIMD word for [`crate::emit_asm_batch`]. Portable SIMD uses `Op` instead.

use std::collections::BTreeSet;

/// Guest GPR in an asm operand, or SP.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum GuestGpr {
    X(u8),
    Sp,
}

/// FP/SIMD word passed through as inline asm.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AsmInsn {
    pub word: u32,
    pub vregs: BTreeSet<u8>,
    pub gprs: Vec<(u8, GuestGpr)>,
    pub flags: bool,
    pub consts: Vec<(u8, u64)>,
}

impl AsmInsn {
    pub(crate) fn new(
        word: u32,
        vregs: BTreeSet<u8>,
        gprs: Vec<(u8, GuestGpr)>,
        flags: bool,
        consts: Vec<(u8, u64)>,
    ) -> Self {
        Self {
            word,
            vregs,
            gprs,
            flags,
            consts,
        }
    }
}

/// Result of lifting one word. Kinds match `Insn.kind` in `recomp/lifter.py`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Insn {
    Op { code: String },
    Asm(AsmInsn),
    B { target: u64 },
    BCond { target: u64, cond: String },
    Bl { target: u64 },
    Blr { target: String },
    Br { target: String },
    Ret,
    Trap { code: String },
}

impl Insn {
    pub fn kind(&self) -> &'static str {
        match self {
            Insn::Op { .. } => "op",
            Insn::Asm(_) => "asm",
            Insn::B { .. } => "b",
            Insn::BCond { .. } => "bcond",
            Insn::Bl { .. } => "bl",
            Insn::Blr { .. } => "blr",
            Insn::Br { .. } => "br",
            Insn::Ret => "ret",
            Insn::Trap { .. } => "trap",
        }
    }

    /// Text [`crate::flag_effect`] reads. A conditional branch uses its condition.
    pub fn flag_text(&self) -> &str {
        match self {
            Insn::BCond { cond, .. } => cond,
            Insn::Op { code } | Insn::Trap { code } => code,
            _ => "",
        }
    }

    pub(crate) fn op(code: String) -> Self {
        Insn::Op { code }
    }

    pub(crate) fn trap(code: String) -> Self {
        Insn::Trap { code }
    }
}

/// How FP and AdvSIMD words are lowered.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SimdLowering {
    /// Inline asm. Gather a run and pass it to [`crate::emit_asm_batch`].
    Asm,
    /// Portable C helpers from `runtime/simd.h`.
    C,
}

/// Decoder for one module. `base` is not stored: every `pc` passed to
/// [`Lifter::lift`] is already a guest address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lifter {
    simd: SimdLowering,
}

impl Lifter {
    pub const fn new(simd: SimdLowering) -> Self {
        Self { simd }
    }

    pub const fn simd(self) -> SimdLowering {
        self.simd
    }
}
