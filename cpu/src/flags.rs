//! NZCV, in the register file and in the function-local [`Flags`] record.
//!
//! Packed flags occupy bits 31..28 of a `u64`, matching `MKFLAGS` and `c->nzcv`.
//! Function-local helpers follow `fsub*`, `fadd*`, `flogic*`, `fc_*`, `fnz_*`,
//! and `adc*f` in `runtime/cpu.h`. A definition stores operands; a condition
//! reads them. `Flags.nz` is the packed form for definitions that are only
//! known packed (CCMP, FCMP, MSR, ADCS).

#![forbid(unsafe_code)]

/// Operands of one flag definition, plus packed NZCV for forms that are only known packed.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    pub a: u64,
    pub b: u64,
    pub nz: u64,
}

/// Condition code. Discriminants match `CC_EQ` .. `CC_LE` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// `MKFLAGS`. Each flag is one bit.
#[inline]
pub const fn mkflags(n: bool, z: bool, c: bool, v: bool) -> u64 {
    ((n as u64) << 31) | ((z as u64) << 30) | ((c as u64) << 29) | ((v as u64) << 28)
}

impl Cond {
    /// `fl_cond`. The C default arm is `CC_LE`.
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

    /// `fc_nz` for an already packed value.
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

/// `fl_cond`.
#[inline]
pub const fn fl_cond(cc: Cond, n: bool, z: bool, c: bool, v: bool) -> bool {
    cc.eval(n, z, c, v)
}

#[inline]
pub(crate) const fn add_flags64(a: u64, b: u64) -> (u64, u64) {
    let r = a.wrapping_add(b);
    let nz = mkflags(
        (r as i64) < 0,
        r == 0,
        r < a,
        (((a ^ r) & (b ^ r)) as i64) < 0,
    );
    (r, nz)
}

#[inline]
pub(crate) const fn add_flags32(a: u32, b: u32) -> (u32, u64) {
    let r = a.wrapping_add(b);
    let nz = mkflags(
        (r as i32) < 0,
        r == 0,
        r < a,
        (((a ^ r) & (b ^ r)) as i32) < 0,
    );
    (r, nz)
}

#[inline]
pub(crate) const fn sub_flags64(a: u64, b: u64) -> (u64, u64) {
    let r = a.wrapping_sub(b);
    let nz = mkflags(
        (r as i64) < 0,
        r == 0,
        a >= b,
        (((a ^ b) & (a ^ r)) as i64) < 0,
    );
    (r, nz)
}

#[inline]
pub(crate) const fn sub_flags32(a: u32, b: u32) -> (u32, u64) {
    let r = a.wrapping_sub(b);
    let nz = mkflags(
        (r as i32) < 0,
        r == 0,
        a >= b,
        (((a ^ b) & (a ^ r)) as i32) < 0,
    );
    (r, nz)
}

#[inline]
pub(crate) const fn logic_flags64(r: u64) -> u64 {
    mkflags((r as i64) < 0, r == 0, false, false)
}

#[inline]
pub(crate) const fn logic_flags32(r: u32) -> u64 {
    mkflags((r as i32) < 0, r == 0, false, false)
}

#[inline]
pub(crate) const fn adcs_flags64(cin: bool, a: u64, b: u64) -> (u64, u64) {
    let r = a.wrapping_add(b).wrapping_add(cin as u64);
    let carry = if cin { r <= a } else { r < a };
    let nz = mkflags(
        (r >> 63) != 0,
        r == 0,
        carry,
        (((a ^ r) & (b ^ r)) >> 63) != 0,
    );
    (r, nz)
}

#[inline]
pub(crate) const fn adcs_flags32(cin: bool, a: u32, b: u32) -> (u32, u64) {
    let r = a.wrapping_add(b).wrapping_add(cin as u32);
    let carry = if cin { r <= a } else { r < a };
    let nz = mkflags(
        (r >> 31) != 0,
        r == 0,
        carry,
        (((a ^ r) & (b ^ r)) >> 31) != 0,
    );
    (r, nz)
}

const _: () = {
    use std::mem::{align_of, size_of};

    assert!(size_of::<Flags>() == 24);
    assert!(align_of::<Flags>() == 8);
    assert!(Cond::Eq as i32 == 0);
    assert!(Cond::Le as i32 == 13);
};
