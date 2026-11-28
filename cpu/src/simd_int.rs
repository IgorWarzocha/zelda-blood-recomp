//! Integer AdvSIMD lane operations and vector walks.

use std::mem;

use crate::simd::{lane_get, lane_set};
use crate::state::Cpu;
use crate::tables::{RECIP, RSQRT};

/// Unsigned-variant flag or'd into a [`Lop`] value. C: `LOP_U`.
pub const LOP_U: i32 = 256;

/// Integer AdvSIMD lane operation. Discriminants match `LOP_*` in source order.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

// Lane width, saturation, and shifts.
fn lmask(sz: u32) -> u64 {
    if sz >= 3 {
        u64::MAX
    } else {
        (1u64 << (8u32 << sz)) - 1
    }
}

fn ebits(sz: u32) -> u32 {
    8u32 << sz.min(3)
}

fn lsx(v: u64, sz: u32) -> i64 {
    if sz >= 3 {
        return v as i64;
    }
    let shift = 64 - ebits(sz);
    ((v << shift) as i64) >> shift
}

fn sat_s(v: i128, sz: u32) -> u64 {
    let bits = ebits(sz);
    let hi = (1i128 << (bits - 1)) - 1;
    let lo = -hi - 1;
    let clamped = if v > hi {
        hi
    } else if v < lo {
        lo
    } else {
        v
    };
    (clamped as u64) & lmask(sz.min(3))
}

fn sat_u(v: i128, sz: u32) -> u64 {
    let bits = ebits(sz);
    if bits >= 64 {
        return if v < 0 {
            0
        } else if v > i128::from(u64::MAX) {
            u64::MAX
        } else {
            v as u64
        };
    }
    let hi = (1i128 << bits) - 1;
    if v > hi {
        lmask(sz)
    } else if v < 0 {
        0
    } else {
        v as u64
    }
}

fn sat_uu(v: u128, sz: u32) -> u64 {
    let mask = u128::from(lmask(sz.min(3)));
    if v > mask { lmask(sz.min(3)) } else { v as u64 }
}

fn shl_i128(v: i128, shift: i32) -> i128 {
    if shift <= 0 {
        return v;
    }
    if shift >= 128 {
        return 0;
    }
    ((v as u128) << (shift as u32)) as i128
}

fn shl_u128(v: u64, shift: u64) -> u128 {
    if shift >= 128 {
        0
    } else {
        u128::from(v) << (shift as u32)
    }
}

fn lshr_s(v: i64, shift: i32, round: bool) -> i128 {
    let shift = shift.min(100);
    if shift <= 0 {
        return i128::from(v);
    }
    let v = i128::from(v);
    if round {
        (v + (1i128 << (shift - 1))) >> shift
    } else {
        v >> shift
    }
}

fn lshr_u(v: u64, shift: i32, round: bool) -> u128 {
    let shift = shift.min(100);
    if shift <= 0 {
        return u128::from(v);
    }
    let v = u128::from(v);
    let shift = shift as u32;
    if round {
        (v + (1u128 << (shift - 1))) >> shift
    } else {
        v >> shift
    }
}

fn shl_u64(v: u64, shift: u32) -> u64 {
    if shift >= 64 { 0 } else { v << shift }
}

fn shr_u64(v: u64, shift: u32) -> u64 {
    if shift >= 64 { 0 } else { v >> shift }
}

/// Carry-less multiply. The second value is the high half. `pmul64`.
pub fn pmul64(a: u64, b: u64) -> (u64, u64) {
    let mut lo = 0u64;
    let mut hi = 0u64;
    for bit in 0..64 {
        if (b >> bit) & 1 == 1 {
            lo ^= a << bit;
            if bit != 0 {
                hi ^= a >> (64 - bit);
            }
        }
    }
    (lo, hi)
}

fn decode(op: i32) -> Option<Lop> {
    if (0..=Lop::Shlli as i32).contains(&op) {
        // `Lop` is `repr(i32)`, contiguous from `Sqadd` = 0 through `Shlli`.
        Some(unsafe { mem::transmute::<i32, Lop>(op) })
    } else {
        None
    }
}

fn abs_diff(left: i128, right: i128) -> i128 {
    if left > right {
        left - right
    } else {
        right - left
    }
}

fn right(unsigned: bool, a: u64, sa: i64, shift: i32, round: bool) -> u64 {
    if unsigned {
        lshr_u(a, shift, round) as u64
    } else {
        lshr_s(sa, shift, round) as u64
    }
}

// Multi-lane integer walks, dot products, and across-vector operations.
pub fn sl_gen(
    cpu: &mut Cpu,
    op: i32,
    sz: i32,
    ne: i32,
    d: i32,
    szd: i32,
    offd: i32,
    keep: bool,
    n: i32,
    szn: i32,
    offn: i32,
    m: i32,
    szm: i32,
    offm: i32,
    bidx: i32,
    bimm: u64,
) {
    let source = cpu.vreg(n);
    let other = if m >= 0 { cpu.vreg(m) } else { 0 };
    let old = cpu.vreg(d);
    let mut result = if keep { old } else { 0 };
    let mut lane = 0i32;
    while lane < ne {
        let y = if m < 0 {
            bimm
        } else {
            let index = if bidx >= 0 { bidx } else { offm + lane };
            lane_get(other, szm as u32, index as u32)
        };
        let value = lop(
            op,
            sz as u32,
            lane_get(source, szn as u32, (offn + lane) as u32),
            y,
            lane_get(old, szd as u32, (offd + lane) as u32),
        );
        lane_set(&mut result, szd as u32, (offd + lane) as u32, value);
        lane += 1;
    }
    cpu.set_vreg(d, result);
}

/// `sl_dot`. Four byte products accumulate into each 32-bit lane.
pub fn sl_dot(cpu: &mut Cpu, unsigned: bool, q: i32, d: i32, n: i32, m: i32) {
    #[cfg(target_arch = "x86_64")]
    {
        sl_dot_sse2(cpu, unsigned, q, d, n, m);
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        sl_dot_lanes(cpu, unsigned, q, d, n, m);
    }
}

/// Bytes are widened before the multiply, so a pair of 255*255 products fits
/// in the 32-bit madd result. Adjacent pairs are one lane. `q == 0` keeps only
/// the low 64 bits, zero-extended.
#[cfg(target_arch = "x86_64")]
fn sl_dot_sse2(cpu: &mut Cpu, unsigned: bool, q: i32, d: i32, n: i32, m: i32) {
    use std::arch::x86_64::{
        _mm_add_epi32, _mm_castps_si128, _mm_castsi128_ps, _mm_cmpgt_epi8, _mm_cvtsi128_si64,
        _mm_loadu_si128, _mm_madd_epi16, _mm_setzero_si128, _mm_shuffle_ps, _mm_storeu_si128,
        _mm_unpackhi_epi8, _mm_unpacklo_epi8,
    };
    let load = |value: u128| unsafe { _mm_loadu_si128(value.to_ne_bytes().as_ptr().cast()) };
    let a = load(cpu.vreg(n));
    let b = load(cpu.vreg(m));
    let acc = load(cpu.vreg(d));
    let zero = unsafe { _mm_setzero_si128() };
    let ah = if unsigned {
        zero
    } else {
        unsafe { _mm_cmpgt_epi8(zero, a) }
    };
    let bh = if unsigned {
        zero
    } else {
        unsafe { _mm_cmpgt_epi8(zero, b) }
    };
    let lo = unsafe { _mm_madd_epi16(_mm_unpacklo_epi8(a, ah), _mm_unpacklo_epi8(b, bh)) };
    let hi = if q != 0 {
        unsafe { _mm_madd_epi16(_mm_unpackhi_epi8(a, ah), _mm_unpackhi_epi8(b, bh)) }
    } else {
        zero
    };
    let even = unsafe { _mm_shuffle_ps(_mm_castsi128_ps(lo), _mm_castsi128_ps(hi), 0x88) };
    let odd = unsafe { _mm_shuffle_ps(_mm_castsi128_ps(lo), _mm_castsi128_ps(hi), 0xdd) };
    let sum = unsafe {
        _mm_add_epi32(
            _mm_add_epi32(_mm_castps_si128(even), _mm_castps_si128(odd)),
            acc,
        )
    };
    let result = if q != 0 {
        let mut bytes = [0u8; 16];
        unsafe { _mm_storeu_si128(bytes.as_mut_ptr().cast(), sum) };
        u128::from_ne_bytes(bytes)
    } else {
        u128::from(unsafe { _mm_cvtsi128_si64(sum) } as u64)
    };
    cpu.set_vreg(d, result);
}

#[cfg(not(target_arch = "x86_64"))]
fn sl_dot_lanes(cpu: &mut Cpu, unsigned: bool, q: i32, d: i32, n: i32, m: i32) {
    let a = cpu.vreg(n);
    let b = cpu.vreg(m);
    let old = cpu.vreg(d);
    let mut result = 0u128;
    let lanes = 2i32 << q;
    for i in 0..lanes {
        let mut sum = lane_get(old, 2, i as u32) as u32;
        for j in 0..4 {
            let x = lane_get(a, 0, (4 * i + j) as u32);
            let y = lane_get(b, 0, (4 * i + j) as u32);
            let sx = if unsigned { x as i32 } else { lsx(x, 0) as i32 };
            let sy = if unsigned { y as i32 } else { lsx(y, 0) as i32 };
            sum = sum.wrapping_add(sx.wrapping_mul(sy) as u32);
        }
        lane_set(&mut result, 2, i as u32, u64::from(sum));
    }
    cpu.set_vreg(d, result);
}

/// `sl_addlp`. Pairwise long add. `accumulate` adds the old wider lane.
pub fn sl_addlp(cpu: &mut Cpu, unsigned: bool, accumulate: bool, q: i32, sz: i32, d: i32, n: i32) {
    let a = cpu.vreg(n);
    let old = cpu.vreg(d);
    let mut result = 0u128;
    let pairs = (4i32 << q) >> sz;
    for i in 0..pairs {
        let x = lane_get(a, sz as u32, (2 * i) as u32);
        let y = lane_get(a, sz as u32, (2 * i + 1) as u32);
        let sum = if unsigned {
            x.wrapping_add(y)
        } else {
            lsx(x, sz as u32).wrapping_add(lsx(y, sz as u32)) as u64
        };
        let acc = if accumulate {
            lane_get(old, (sz + 1) as u32, i as u32)
        } else {
            0
        };
        lane_set(
            &mut result,
            (sz + 1) as u32,
            i as u32,
            sum.wrapping_add(acc),
        );
    }
    cpu.set_vreg(d, result);
}

/// `sl_across`. `op` 0 is ADDV, 1 is a long add, 2 is max, 3 is min.
pub fn sl_across(cpu: &mut Cpu, op: i32, unsigned: bool, q: i32, sz: i32, d: i32, n: i32) {
    let a = cpu.vreg(n);
    let lanes = (8i32 << q) >> sz;
    let mut acc = if unsigned {
        lane_get(a, sz as u32, 0) as i64
    } else {
        lsx(lane_get(a, sz as u32, 0), sz as u32)
    };
    for i in 1..lanes {
        let x = if unsigned {
            lane_get(a, sz as u32, i as u32) as i64
        } else {
            lsx(lane_get(a, sz as u32, i as u32), sz as u32)
        };
        acc = if op <= 1 {
            acc.wrapping_add(x)
        } else if op == 2 {
            if unsigned {
                if (x as u64) > (acc as u64) { x } else { acc }
            } else if x > acc {
                x
            } else {
                acc
            }
        } else if unsigned {
            if (x as u64) < (acc as u64) { x } else { acc }
        } else if x < acc {
            x
        } else {
            acc
        };
    }
    let mask_sz = if op == 1 { (sz + 1) as u32 } else { sz as u32 };
    cpu.set_vreg(d, u128::from((acc as u64) & lmask(mask_sz.min(3))));
}

/// `sl_pmull64`. 64×64 carry-less product into a 128-bit register. `part` selects the half.
pub fn sl_pmull64(cpu: &mut Cpu, part: i32, d: i32, n: i32, m: i32) {
    let (lo, hi) = pmul64(
        lane_get(cpu.vreg(n), 3, part as u32),
        lane_get(cpu.vreg(m), 3, part as u32),
    );
    cpu.set_vreg(d, (u128::from(hi) << 64) | u128::from(lo));
}
