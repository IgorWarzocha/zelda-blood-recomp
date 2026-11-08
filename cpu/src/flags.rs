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

/// `adc64f`. Does not write [`Flags`].
#[inline]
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

const _: () = {
    use std::mem::{align_of, size_of};

    assert!(size_of::<Flags>() == 24);
    assert!(align_of::<Flags>() == 8);
    assert!(Cond::Eq as i32 == 0);
    assert!(Cond::Le as i32 == 13);
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Cpu;

    const CC: [Cond; 14] = [
        Cond::Eq,
        Cond::Ne,
        Cond::Cs,
        Cond::Cc,
        Cond::Mi,
        Cond::Pl,
        Cond::Vs,
        Cond::Vc,
        Cond::Hi,
        Cond::Ls,
        Cond::Ge,
        Cond::Lt,
        Cond::Gt,
        Cond::Le,
    ];

    fn pairs64() -> [u64; 8] {
        [
            0,
            1,
            2,
            42,
            i64::MAX as u64,
            i64::MIN as u64,
            u64::MAX,
            0x8000_0000_0000_0001,
        ]
    }

    #[test]
    fn packed_add_and_sub_match_known_edges() {
        let mut cpu = Cpu::new();
        assert_eq!(cpu.adds64(u64::MAX, 1), 0);
        assert_eq!(cpu.nzcv, mkflags(false, true, true, false));
        assert!(cpu.cond(Cond::Eq));
        assert!(cpu.cond(Cond::Cs));
        assert!(!cpu.cond(Cond::Hi));
        assert!(cpu.cond(Cond::Ls));

        assert_eq!(cpu.adds64(i64::MAX as u64, 1), i64::MIN as u64);
        assert_eq!(cpu.nzcv, mkflags(true, false, false, true));
        assert!(cpu.cond(Cond::Vs));
        assert!(cpu.cond(Cond::Mi));
        assert!(cpu.cond(Cond::Ge));
        assert!(!cpu.cond(Cond::Lt));

        assert_eq!(cpu.adds64(i64::MIN as u64, i64::MIN as u64), 0);
        assert_eq!(cpu.nzcv, mkflags(false, true, true, true));

        assert_eq!(cpu.subs64(0, 1), u64::MAX);
        assert_eq!(cpu.nzcv, mkflags(true, false, false, false));
        assert!(cpu.cond(Cond::Cc));
        assert!(cpu.cond(Cond::Lt));

        assert_eq!(cpu.subs64(5, 3), 2);
        assert!(cpu.cond(Cond::Hi));
        assert!(cpu.cond(Cond::Ge));
        assert_eq!(cpu.subs64(3, 5), 3u64.wrapping_sub(5));
        assert!(cpu.cond(Cond::Cc));
        assert!(cpu.cond(Cond::Lt));

        assert_eq!(cpu.subs64(i64::MIN as u64, 1), i64::MAX as u64);
        assert_eq!(cpu.nzcv, mkflags(false, false, true, true));
    }

    #[test]
    fn thirty_two_bit_edges_use_the_same_nzcv_bits() {
        let mut cpu = Cpu::new();
        assert_eq!(cpu.adds32(0x7fff_ffff, 1), 0x8000_0000);
        assert_eq!(cpu.nzcv, mkflags(true, false, false, true));
        assert_eq!(cpu.adds32(u32::MAX, 1), 0);
        assert_eq!(cpu.nzcv, mkflags(false, true, true, false));
        assert_eq!(cpu.subs32(0, 1), u32::MAX);
        assert_eq!(cpu.nzcv, mkflags(true, false, false, false));
        assert_eq!(cpu.subs32(0x8000_0000, 1), 0x7fff_ffff);
        assert_eq!(cpu.nzcv, mkflags(false, false, true, true));
    }

    #[test]
    fn local_flags_agree_with_the_register_file() {
        for a in pairs64() {
            for b in pairs64() {
                let mut cpu = Cpu::new();
                let r = cpu.adds64(a, b);
                let mut f = Flags { a: 0, b: 0, nz: 0 };
                assert_eq!(fadd64(&mut f, a, b), r);
                assert_eq!(nz_add64(a, b), cpu.nzcv);
                assert_eq!(fnz_add64(&f), cpu.nzcv);
                for cc in CC {
                    assert_eq!(fc_add64(&f, cc), cpu.cond(cc), "add {a:#x} {b:#x} {cc:?}");
                }

                let r = cpu.subs64(a, b);
                assert_eq!(fsub64(&mut f, a, b), r);
                assert_eq!(nz_sub64(a, b), cpu.nzcv);
                for cc in CC {
                    assert_eq!(fc_sub64(&f, cc), cpu.cond(cc), "sub {a:#x} {b:#x} {cc:?}");
                }

                let r = cpu.logic64(a);
                flogic64(&mut f, a);
                assert_eq!(fnz_logic64(&f), cpu.nzcv);
                assert_eq!(r, a);
                for cc in CC {
                    assert_eq!(fc_logic64(&f, cc), cpu.cond(cc));
                }
            }
        }
    }

    #[test]
    fn local_thirty_two_bit_flags_truncate() {
        let values = [0u32, 1, 0x7fff_ffff, 0x8000_0000, u32::MAX, 42];
        for a in values {
            for b in values {
                let mut cpu = Cpu::new();
                let mut f = Flags { a: 0, b: 0, nz: 0 };
                assert_eq!(fadd32(&mut f, a, b), cpu.adds32(a, b));
                assert_eq!(fnz_add32(&f), cpu.nzcv);
                assert_eq!(fsub32(&mut f, a, b), cpu.subs32(a, b));
                assert_eq!(fnz_sub32(&f), cpu.nzcv);
                for cc in CC {
                    assert_eq!(fc_sub32(&f, cc), cpu.cond(cc));
                }
                cpu.logic32(a);
                flogic32(&mut f, a);
                assert_eq!(fnz_logic32(&f), cpu.nzcv);
            }
        }
    }

    #[test]
    fn carry_in_and_packed_nz_are_distinct_from_operands() {
        let mut cpu = Cpu::new();
        cpu.nzcv = mkflags(false, false, true, false);
        assert_eq!(cpu.adc64(5, 7), 13);
        assert_eq!(cpu.nzcv, mkflags(false, false, true, false));
        assert_eq!(cpu.sbc64(5, 3), 2);
        assert_eq!(cpu.nzcv, mkflags(false, false, true, false));

        cpu.nzcv = mkflags(false, false, false, false);
        assert_eq!(cpu.sbc64(5, 3), 1);
        assert_eq!(cpu.adcs64(5, 7), 12);
        assert_eq!(cpu.nzcv, mkflags(false, false, false, false));

        cpu.nzcv = mkflags(false, false, true, false);
        assert_eq!(cpu.adcs64(u64::MAX, 0), 0);
        assert_eq!(cpu.nzcv, mkflags(false, true, true, false));
        cpu.nzcv = mkflags(false, false, true, false);
        assert_eq!(cpu.adcs64(1, u64::MAX), 1);
        assert_eq!(cpu.nzcv, mkflags(false, false, true, false));

        let mut f = Flags { a: 9, b: 8, nz: 0 };
        assert_eq!(adcs64f(&mut f, true, 1, 1), 3);
        assert_eq!(f.a, 9);
        assert_eq!(f.b, 8);
        assert_eq!(f.nz, mkflags(false, false, false, false));
        assert_eq!(sbcs64f(&mut f, true, 5, 3), adcs_flags64(true, 5, !3).0);
        assert_eq!(f.nz, adcs_flags64(true, 5, !3).1);

        let mut kept = Flags {
            a: 1,
            b: 2,
            nz: 0x111,
        };
        assert_eq!(fsub64(&mut kept, 5, 3), 2);
        assert_eq!(kept.nz, 0x111);
        assert!(fc_sub64(&kept, Cond::Hi));

        flogic64(&mut kept, 1u64 << 63);
        assert_eq!(kept.b, 3);
        assert!(fc_logic64(&kept, Cond::Mi));
        assert!(!fc_logic64(&kept, Cond::Cs));
        assert!(!fc_logic64(&kept, Cond::Vs));

        let packed = Flags {
            a: 1,
            b: 2,
            nz: mkflags(true, false, true, false),
        };
        assert!(fc_nz(&packed, Cond::Mi));
        assert!(fc_nz(&packed, Cond::Cs));
        assert!(!fc_nz(&packed, Cond::Eq));
        assert!(!fc_nz(&packed, Cond::Vs));
        assert_eq!(fnz_nz(&packed), packed.nz);
    }

    #[test]
    fn adcs_signed_overflow_and_logic_clears_carry() {
        let mut cpu = Cpu::new();
        cpu.nzcv = mkflags(false, false, true, false);
        assert_eq!(cpu.adcs32(0x7fff_ffff, 0), 0x8000_0000);
        assert_eq!(cpu.nzcv, mkflags(true, false, false, true));

        cpu.logic64(0);
        assert_eq!(cpu.nzcv, mkflags(false, true, false, false));
        assert!(cpu.cond(Cond::Eq));
        assert!(!cpu.cond(Cond::Cs));
        cpu.logic32(0x8000_0000);
        assert_eq!(cpu.nzcv, mkflags(true, false, false, false));
    }
}
