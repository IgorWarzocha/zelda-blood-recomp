//! One-lane integer AdvSIMD operation (`lop`).

use crate::simd::Lop;
use crate::simd_sat::{
    abs_diff, decode, ebits, lmask, lshr_s, lshr_u, lsx, pmul64, right, sat_s, sat_u, sat_uu,
    shl_i128, shl_u128, shl_u64, shr_u64,
};
use crate::tables::{RECIP, RSQRT};

pub fn lop(op: i32, sz: u32, a: u64, b: u64, d: u64) -> u64 {
    let sz = sz.min(3);
    let unsigned = (op >> 8) != 0;
    let Some(kind) = decode(op & 255) else {
        return 0;
    };
    let sa = lsx(a, sz);
    let sb = lsx(b, sz);
    let xa = if unsigned {
        i128::from(a)
    } else {
        i128::from(sa)
    };
    let xb = if unsigned {
        i128::from(b)
    } else {
        i128::from(sb)
    };
    let sh = b as i8 as i32;
    let bits = ebits(sz);
    match kind {
        Lop::Sqadd => sat_s(i128::from(sa) + i128::from(sb), sz),
        Lop::Uqadd => sat_u(i128::from(a) + i128::from(b), sz),
        Lop::Sqsub => sat_s(i128::from(sa) - i128::from(sb), sz),
        Lop::Uqsub => sat_u(i128::from(a) - i128::from(b), sz),
        Lop::Suqadd => sat_s(i128::from(lsx(d, sz)) + i128::from(a), sz),
        Lop::Usqadd => sat_u(i128::from(d) + i128::from(sa), sz),
        Lop::Shl | Lop::Rshl | Lop::Qshl | Lop::Qrshl => {
            let saturating = matches!(kind, Lop::Qshl | Lop::Qrshl);
            let round = matches!(kind, Lop::Rshl | Lop::Qrshl);
            if sh >= 0 {
                if saturating {
                    let amount = if sh > 64 { 64 } else { sh };
                    if unsigned {
                        sat_uu(shl_u128(a, amount as u64), sz)
                    } else {
                        sat_s(shl_i128(i128::from(sa), amount), sz)
                    }
                } else if sh as u32 >= bits {
                    0
                } else {
                    shl_u64(a, sh as u32)
                }
            } else {
                right(unsigned, a, sa, -sh, round)
            }
        }
        Lop::Shli => shl_u64(a, b as u32),
        Lop::Qshli => {
            if unsigned {
                sat_uu(shl_u128(a, b), sz)
            } else {
                sat_s(shl_i128(i128::from(sa), b as i32), sz)
            }
        }
        Lop::Qshlui => sat_u(shl_i128(i128::from(sa), b as i32), sz),
        Lop::Shri => right(unsigned, a, sa, b as i32, false),
        Lop::Rshri => right(unsigned, a, sa, b as i32, true),
        Lop::Srai => d.wrapping_add(right(unsigned, a, sa, b as i32, false)),
        Lop::Rsrai => d.wrapping_add(right(unsigned, a, sa, b as i32, true)),
        Lop::Sri => {
            let shift = b as u32;
            if shift >= bits {
                d
            } else {
                let mask = lmask(sz) >> shift;
                (d & !mask) | shr_u64(a, shift)
            }
        }
        Lop::Sli => {
            let shift = b as u32;
            if shift >= 64 {
                d
            } else {
                let mask = shl_u64(lmask(sz), shift) & lmask(sz);
                (d & !mask) | (shl_u64(a, shift) & mask)
            }
        }
        Lop::Sqdmulh => sat_s((i128::from(sa) * i128::from(sb) * 2) >> bits, sz),
        Lop::Sqrdmulh => {
            let round = 1i128 << (bits - 1);
            sat_s((i128::from(sa) * i128::from(sb) * 2 + round) >> bits, sz)
        }
        Lop::Pmul | Lop::Pmull => pmul64(a, b).0,
        Lop::Sqabs => sat_s(
            if sa < 0 {
                -i128::from(sa)
            } else {
                i128::from(sa)
            },
            sz,
        ),
        Lop::Sqneg => sat_s(-i128::from(sa), sz),
        Lop::Abs => {
            if sa < 0 {
                sa.wrapping_neg() as u64
            } else {
                sa as u64
            }
        }
        Lop::Neg => a.wrapping_neg(),
        Lop::Cls => {
            let x = ((sa ^ (sa >> 1)) as u64) & lmask(sz);
            let zeros = if x == 0 {
                bits
            } else {
                (x << (64 - bits)).leading_zeros()
            };
            u64::from(zeros.wrapping_sub(1))
        }
        Lop::Clz => {
            let x = a & lmask(sz);
            if x == 0 {
                u64::from(bits)
            } else {
                u64::from((x << (64 - bits)).leading_zeros())
            }
        }
        Lop::Cnt => u64::from(a.count_ones()),
        Lop::Rbit => u64::from((a as u8).reverse_bits()),
        Lop::Urecpe => {
            if a >> 31 == 0 {
                0xffff_ffff
            } else {
                let index = ((a >> 23) & 255) as usize;
                u64::from(256 + u32::from(RECIP[index])) << 23
            }
        }
        Lop::Ursqrte => {
            if a >> 30 == 0 {
                0xffff_ffff
            } else {
                let index = (((a >> 23) & 511) - 128) as usize;
                u64::from(256 + u32::from(RSQRT[index])) << 23
            }
        }
        Lop::Hadd => ((xa + xb) >> 1) as u64,
        Lop::Rhadd => ((xa + xb + 1) >> 1) as u64,
        Lop::Hsub => ((xa - xb) >> 1) as u64,
        Lop::Abd | Lop::Abdl => abs_diff(xa, xb) as u64,
        Lop::Aba | Lop::Abal => d.wrapping_add(abs_diff(xa, xb) as u64),
        Lop::Addl => (xa + xb) as u64,
        Lop::Subl => (xa - xb) as u64,
        Lop::Mlal => d.wrapping_add((xa * xb) as u64),
        Lop::Mlsl => d.wrapping_sub((xa * xb) as u64),
        Lop::Mull => (xa * xb) as u64,
        Lop::Addw => a.wrapping_add(xb as u64),
        Lop::Subw => a.wrapping_sub(xb as u64),
        Lop::Sqdmull => sat_s(i128::from(sa) * i128::from(sb) * 2, sz + 1),
        Lop::Sqdmlal => {
            let prod = sat_s(i128::from(sa) * i128::from(sb) * 2, sz + 1);
            sat_s(
                i128::from(lsx(d, sz + 1)) + i128::from(lsx(prod, sz + 1)),
                sz + 1,
            )
        }
        Lop::Sqdmlsl => {
            let prod = sat_s(i128::from(sa) * i128::from(sb) * 2, sz + 1);
            sat_s(
                i128::from(lsx(d, sz + 1)) - i128::from(lsx(prod, sz + 1)),
                sz + 1,
            )
        }
        Lop::Shll => shl_u64(a, bits),
        Lop::Xtn => a,
        Lop::Sqxtn => sat_s(i128::from(lsx(a, sz + 1)), sz),
        Lop::Uqxtn => sat_u(i128::from(a), sz),
        Lop::Sqxtun => sat_u(i128::from(lsx(a, sz + 1)), sz),
        Lop::Shrn => shr_u64(a, b as u32),
        Lop::Rshrn => lshr_u(a, b as i32, true) as u64,
        Lop::Qshrn | Lop::Qrshrn => {
            let round = kind == Lop::Qrshrn;
            if unsigned {
                sat_u(lshr_u(a, b as i32, round) as i128, sz)
            } else {
                sat_s(lshr_s(lsx(a, sz + 1), b as i32, round), sz)
            }
        }
        Lop::Qshrun => sat_u(lshr_s(lsx(a, sz + 1), b as i32, false), sz),
        Lop::Qrshrun => sat_u(lshr_s(lsx(a, sz + 1), b as i32, true), sz),
        Lop::Addhn => shr_u64(a.wrapping_add(b), bits),
        Lop::Raddhn => shr_u64(a.wrapping_add(b).wrapping_add(1u64 << (bits - 1)), bits),
        Lop::Subhn => shr_u64(a.wrapping_sub(b), bits),
        Lop::Rsubhn => shr_u64(a.wrapping_sub(b).wrapping_add(1u64 << (bits - 1)), bits),
        Lop::Shlli => shl_u64(xa as u64, b as u32),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simd::Lop;
    use crate::simd_sat::pmul64;

    #[test]
    fn saturating_byte_arithmetic() {
        assert_eq!(lop(Lop::Sqadd as i32, 0, 100, 100, 0) & 0xff, 127);
        assert_eq!(lop(Lop::Sqadd as i32, 0, 0x80, 0x80, 0) & 0xff, 0x80);
        assert_eq!(lop(Lop::Uqadd as i32, 0, 200, 200, 0) & 0xff, 255);
        assert_eq!(lop(Lop::Uqsub as i32, 0, 1, 2, 0) & 0xff, 0);
        assert_eq!(lop(Lop::Sqabs as i32, 0, 0x80, 0, 0) & 0xff, 127);
        assert_eq!(lop(Lop::Sqneg as i32, 0, 0x80, 0, 0) & 0xff, 127);
    }

    #[test]
    fn shifts_counts_and_polynomial() {
        assert_eq!(lop(Lop::Shl as i32, 0, 3, 1, 0) & 0xff, 6);
        assert_eq!(lop(Lop::Shl as i32, 0, 0x80, 0xff, 0) as u8, 0xc0);
        assert_eq!(lop(Lop::Rshl as i32, 0, 5, 0xff, 0) & 0xff, 3);
        assert_eq!(lop(Lop::Clz as i32, 0, 1, 0, 0), 7);
        assert_eq!(lop(Lop::Clz as i32, 0, 0, 0, 0), 8);
        assert_eq!(lop(Lop::Cnt as i32, 0, 0b1011, 0, 0), 3);
        assert_eq!(pmul64(3, 3), (5, 0));
        assert_eq!(pmul64(1, 1), (1, 0));
        assert_eq!(pmul64(1 << 63, 1 << 63), (0, 1 << 62));
    }
}
