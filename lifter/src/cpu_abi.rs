//! Guest CPU ABI layout and offline instruction enum definitions used by the
//! Cranelift lifter.
//!
//! Register-file layout, NZCV condition codes, and FP/AdvSIMD operation
//! discriminants follow `runtime/cpu.h`, `runtime/simd.h`, and
//! `runtime/simd_fp.h` (LAS Recomp, MIT, Copyright (c) 2026 Peiikai).

#![forbid(unsafe_code)]

const V_OFFSET: usize = 512;
const PAD_START: usize = 360;

/// Guest register file layout, 16-byte aligned, with `v` at byte 512.
#[repr(C, align(16))]
#[allow(dead_code)]
pub struct Cpu {
    pub x: [u64; 32],
    pub sp: u64,
    pub pc: u64,
    pub nzcv: u64,
    pub tpidr: u64,
    pub tpidrro: u64,
    pub excl_addr: u64,
    pub excl_val: u64,
    pub thread: *mut (),
    pub fpcr: u64,
    pub fpsr: u64,
    pub excl_val_hi: u64,
    pub guest_jumps: *mut (),
    pub gpu_operand_page: u64,
    pub _pad: [u8; V_OFFSET - PAD_START],
    pub v: [u128; 32],
}

const _: () = {
    use std::mem::{align_of, offset_of, size_of};

    assert!(align_of::<Cpu>() == 16);
    assert!(size_of::<Cpu>() == 1024);
    assert!(offset_of!(Cpu, x) == 0);
    assert!(offset_of!(Cpu, sp) == 256);
    assert!(offset_of!(Cpu, pc) == 264);
    assert!(offset_of!(Cpu, nzcv) == 272);
    assert!(offset_of!(Cpu, tpidr) == 280);
    assert!(offset_of!(Cpu, tpidrro) == 288);
    assert!(offset_of!(Cpu, excl_addr) == 296);
    assert!(offset_of!(Cpu, fpcr) == 320);
    assert!(offset_of!(Cpu, fpsr) == 328);
    assert!(offset_of!(Cpu, v) == V_OFFSET);
};

/// `FPCR.RMode` mask. 0 nearest, 1 toward +inf, 2 toward -inf, 3 toward zero.
pub const FPCR_RM: u64 = 3 << 22;

/// Condition code. Discriminants match `CC_EQ` .. `CC_LE` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    Cs = 2,
    Cc = 3,
    Mi = 4,
    Pl = 5,
    Vs = 6,
    Vc = 7,
    Hi = 8,
    Ls = 9,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

impl Cond {
    #[inline]
    pub const fn eval(self, n: bool, z: bool, c: bool, v: bool) -> bool {
        match self {
            Cond::Eq => z,
            Cond::Ne => !z,
            Cond::Cs => c,
            Cond::Cc => !c,
            Cond::Mi => n,
            Cond::Pl => !n,
            Cond::Vs => v,
            Cond::Vc => !v,
            Cond::Hi => c && !z,
            Cond::Ls => !c || z,
            Cond::Ge => n == v,
            Cond::Lt => n != v,
            Cond::Gt => !z && n == v,
            Cond::Le => z || n != v,
        }
    }

    #[inline]
    pub const fn eval_packed(self, nzcv: u64) -> bool {
        self.eval(
            (nzcv >> 31) & 1 != 0,
            (nzcv >> 30) & 1 != 0,
            (nzcv >> 29) & 1 != 0,
            (nzcv >> 28) & 1 != 0,
        )
    }
}

/// Scalar FP / AdvSIMD arithmetic kind. Discriminants match `FOP_*` and
/// `cg_guest_fp_value_v2` recipe codes in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fop {
    Add = 0,
    Sub = 1,
    Mul = 2,
    Mulx = 3,
    Nmul = 4,
    Div = 5,
    Abd = 6,
    Sqrt = 7,
    Madd = 8,
    Recps = 9,
    Rsqrts = 10,
    Max = 11,
    Min = 12,
    Maxnm = 13,
    Minnm = 14,
}

/// Reciprocal and reciprocal-square-root estimate kind. Discriminants match
/// `cg_guest_fp_value_v2` estimate recipe codes (`FP_ESTIMATE_BASE + kind`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Estimate {
    Recpe = 0,
    Rsqrte = 1,
    Recpx = 2,
}

/// Integer AdvSIMD lane operation. Discriminants match `LOP_*` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Lop {
    Sqadd = 0,
    Uqadd = 1,
    Sqsub = 2,
    Uqsub = 3,
    Suqadd = 4,
    Usqadd = 5,
    Shl = 6,
    Rshl = 7,
    Qshl = 8,
    Qrshl = 9,
    Shli = 10,
    Qshli = 11,
    Qshlui = 12,
    Shri = 13,
    Rshri = 14,
    Srai = 15,
    Rsrai = 16,
    Sri = 17,
    Sli = 18,
    Sqdmulh = 19,
    Sqrdmulh = 20,
    Pmul = 21,
    Sqabs = 22,
    Sqneg = 23,
    Abs = 24,
    Neg = 25,
    Cls = 26,
    Clz = 27,
    Cnt = 28,
    Rbit = 29,
    Urecpe = 30,
    Ursqrte = 31,
    Hadd = 32,
    Rhadd = 33,
    Hsub = 34,
    Abd = 35,
    Aba = 36,
    Addl = 37,
    Subl = 38,
    Abdl = 39,
    Abal = 40,
    Mlal = 41,
    Mlsl = 42,
    Mull = 43,
    Addw = 44,
    Subw = 45,
    Sqdmull = 46,
    Sqdmlal = 47,
    Sqdmlsl = 48,
    Pmull = 49,
    Shll = 50,
    Xtn = 51,
    Sqxtn = 52,
    Uqxtn = 53,
    Sqxtun = 54,
    Shrn = 55,
    Rshrn = 56,
    Qshrn = 57,
    Qrshrn = 58,
    Qshrun = 59,
    Qrshrun = 60,
    Addhn = 61,
    Raddhn = 62,
    Subhn = 63,
    Rsubhn = 64,
    Shlli = 65,
}
