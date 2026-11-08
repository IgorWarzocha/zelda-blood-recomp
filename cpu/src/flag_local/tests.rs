use super::*;
use crate::flags::mkflags;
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
