//! Function-local NZCV helpers (`fsub`, `fadd`, `flogic`, `fc_*`, `fnz_*`, `adc*f`).

use crate::flags::{
    adcs_flags32, adcs_flags64, add_flags32, add_flags64, logic_flags32, logic_flags64,
    sub_flags32, sub_flags64, Cond, Flags,
};

pub const fn adc64f(cin: bool, a: u64, b: u64) -> u64 {
    a.wrapping_add(b).wrapping_add(cin as u64)
}

/// `sbc64f`. `a - b - 1 + cin`.
#[inline]
pub const fn sbc64f(cin: bool, a: u64, b: u64) -> u64 {
    a.wrapping_sub(b).wrapping_sub(1).wrapping_add(cin as u64)
}

/// `adc32f`.
#[inline]
pub const fn adc32f(cin: bool, a: u32, b: u32) -> u32 {
    a.wrapping_add(b).wrapping_add(cin as u32)
}

/// `sbc32f`.
#[inline]
pub const fn sbc32f(cin: bool, a: u32, b: u32) -> u32 {
    a.wrapping_sub(b).wrapping_sub(1).wrapping_add(cin as u32)
}

/// `fsub64`. Stores the operands and returns `a - b`. Does not write `nz`.
#[inline]
pub fn fsub64(f: &mut Flags, a: u64, b: u64) -> u64 {
    f.a = a;
    f.b = b;
    a.wrapping_sub(b)
}

/// `fc_sub64`.
#[inline]
pub fn fc_sub64(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(nz_sub64(f.a, f.b))
}

/// `nz_sub64`.
#[inline]
pub const fn nz_sub64(a: u64, b: u64) -> u64 {
    sub_flags64(a, b).1
}

/// `fnz_sub64`.
#[inline]
pub fn fnz_sub64(f: &Flags) -> u64 {
    nz_sub64(f.a, f.b)
}

/// `fsub32`. The operands are stored zero-extended.
#[inline]
pub fn fsub32(f: &mut Flags, a: u32, b: u32) -> u32 {
    f.a = u64::from(a);
    f.b = u64::from(b);
    a.wrapping_sub(b)
}

/// `fc_sub32`.
#[inline]
pub fn fc_sub32(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(nz_sub32(f.a as u32, f.b as u32))
}

/// `nz_sub32`.
#[inline]
pub const fn nz_sub32(a: u32, b: u32) -> u64 {
    sub_flags32(a, b).1
}

/// `fnz_sub32`.
#[inline]
pub fn fnz_sub32(f: &Flags) -> u64 {
    nz_sub32(f.a as u32, f.b as u32)
}

/// `fadd64`.
#[inline]
pub fn fadd64(f: &mut Flags, a: u64, b: u64) -> u64 {
    f.a = a;
    f.b = b;
    a.wrapping_add(b)
}

/// `nz_add64`.
#[inline]
pub const fn nz_add64(a: u64, b: u64) -> u64 {
    add_flags64(a, b).1
}

/// `fc_add64`.
#[inline]
pub fn fc_add64(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(nz_add64(f.a, f.b))
}

/// `fnz_add64`.
#[inline]
pub fn fnz_add64(f: &Flags) -> u64 {
    nz_add64(f.a, f.b)
}

/// `fadd32`.
#[inline]
pub fn fadd32(f: &mut Flags, a: u32, b: u32) -> u32 {
    f.a = u64::from(a);
    f.b = u64::from(b);
    a.wrapping_add(b)
}

/// `nz_add32`.
#[inline]
pub const fn nz_add32(a: u32, b: u32) -> u64 {
    add_flags32(a, b).1
}

/// `fc_add32`.
#[inline]
pub fn fc_add32(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(nz_add32(f.a as u32, f.b as u32))
}

/// `fnz_add32`.
#[inline]
pub fn fnz_add32(f: &Flags) -> u64 {
    nz_add32(f.a as u32, f.b as u32)
}

/// `flogic64`. The result is stored in `a`. `b` is left alone.
#[inline]
pub fn flogic64(f: &mut Flags, r: u64) -> u64 {
    f.a = r;
    r
}

/// `fc_logic64`. Carry and overflow are clear.
#[inline]
pub fn fc_logic64(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(logic_flags64(f.a))
}

/// `fnz_logic64`.
#[inline]
pub fn fnz_logic64(f: &Flags) -> u64 {
    logic_flags64(f.a)
}

/// `flogic32`.
#[inline]
pub fn flogic32(f: &mut Flags, r: u32) -> u32 {
    f.a = u64::from(r);
    r
}

/// `fc_logic32`.
#[inline]
pub fn fc_logic32(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(logic_flags32(f.a as u32))
}

/// `fnz_logic32`.
#[inline]
pub fn fnz_logic32(f: &Flags) -> u64 {
    logic_flags32(f.a as u32)
}

/// `fc_nz`.
#[inline]
pub fn fc_nz(f: &Flags, cc: Cond) -> bool {
    cc.eval_packed(f.nz)
}

/// `fnz_nz`.
#[inline]
pub fn fnz_nz(f: &Flags) -> u64 {
    f.nz
}

/// `adcs64f`. Writes `nz` and leaves `a` and `b` unchanged.
#[inline]
pub fn adcs64f(f: &mut Flags, cin: bool, a: u64, b: u64) -> u64 {
    let (r, nz) = adcs_flags64(cin, a, b);
    f.nz = nz;
    r
}

/// `sbcs64f`. `adcs64f(cin, a, !b)`.
#[inline]
pub fn sbcs64f(f: &mut Flags, cin: bool, a: u64, b: u64) -> u64 {
    adcs64f(f, cin, a, !b)
}

/// `adcs32f`.
#[inline]
pub fn adcs32f(f: &mut Flags, cin: bool, a: u32, b: u32) -> u32 {
    let (r, nz) = adcs_flags32(cin, a, b);
    f.nz = nz;
    r
}

/// `sbcs32f`.
#[inline]
pub fn sbcs32f(f: &mut Flags, cin: bool, a: u32, b: u32) -> u32 {
    adcs32f(f, cin, a, !b)
}

#[cfg(test)]
mod tests;
