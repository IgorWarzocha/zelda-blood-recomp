//! Precision conversions from `runtime/simd.h`: half, single, and double.
//!
//! Half-precision honours `FPCR.AHP`. Flush-to-zero applies to single and double
//! inputs and never to a half-precision source. NaN payloads are placed where
//! the C helpers place them.

#![forbid(unsafe_code)]

use crate::fp_arith::with_rounding;
use crate::fp_class::{fz_d, fz_s};
use crate::simd::{fpcr_rmode, simd_directed, Vf32, Vf64, FPCR_AHP, FPCR_DN, FPCR_FZ};
use crate::simd_view::{lane_get, lane_set};
use crate::state::Cpu;

fn nan_f32(bits: u32) -> bool {
    bits & 0x7fff_ffff > 0x7f80_0000
}

fn nan_f64(bits: u64) -> bool {
    bits & 0x7fff_ffff_ffff_ffff > 0x7ff0_0000_0000_0000
}

/// `simd_rnd_shift`. `rm` is FPCR.RMode. `sh <= 0` returns `m`; `sh >= 64` keeps only a sticky bump.
pub fn simd_rnd_shift(m: u64, sh: i32, rm: i32, neg: bool) -> u64 {
    if sh <= 0 {
        return m;
    }
    if sh >= 64 {
        return u64::from((rm == 1 && !neg && m != 0) || (rm == 2 && neg && m != 0));
    }
    let mut q = m >> sh;
    let rem = m & ((1u64 << sh) - 1);
    let half = 1u64 << (sh - 1);
    if rm == 0 {
        q += u64::from(rem > half || (rem == half && q & 1 == 1));
    } else if rm == 1 {
        q += u64::from(rem != 0 && !neg);
    } else if rm == 2 {
        q += u64::from(rem != 0 && neg);
    }
    q
}

/// `simd_d2h`. `bits` is the IEEE-754 binary64 encoding.
pub fn simd_d2h(cpu: &Cpu, bits: u64) -> u16 {
    let ahp = cpu.fpcr & FPCR_AHP != 0;
    let rm = fpcr_rmode(cpu.fpcr) as i32;
    let neg = bits >> 63 != 0;
    let sign = u16::from(neg) << 15;
    let exp = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    if exp == 0x7ff {
        if frac != 0 {
            return if ahp {
                sign
            } else if cpu.fpcr & FPCR_DN != 0 {
                0x7e00
            } else {
                sign | 0x7e00 | (frac >> 42) as u16
            };
        }
        return if ahp { sign | 0x7fff } else { sign | 0x7c00 };
    }
    if exp == 0 && frac == 0 {
        return sign;
    }
    let mant = if exp != 0 { frac | (1u64 << 52) } else { frac };
    let scale = if exp != 0 { exp - 1075 } else { -1074 };
    let unbiased = if exp != 0 { exp - 1023 } else { -1023 };
    let rounded = if unbiased < -14 {
        simd_rnd_shift(mant, -24 - scale, rm, neg) as i32
    } else {
        ((unbiased + 14) << 10) + simd_rnd_shift(mant, 42, rm, neg) as i32
    };
    if ahp {
        return sign
            | if rounded > 0x7fff {
                0x7fff
            } else {
                rounded as u16
            };
    }
    if rounded >= 0x7c00 {
        let inf = rm == 0 || (rm == 1 && !neg) || (rm == 2 && neg);
        return sign | if inf { 0x7c00 } else { 0x7bff };
    }
    sign | rounded as u16
}

/// `simd_s2h`.
pub fn simd_s2h(cpu: &Cpu, value: f32) -> u16 {
    let bits = fz_s(cpu, value).to_bits();
    let wide = if nan_f32(bits) {
        (u64::from(bits >> 31) << 63) | 0x7ff0_0000_0000_0000 | (u64::from(bits & 0x7f_ffff) << 29)
    } else {
        f64::from(f32::from_bits(bits)).to_bits()
    };
    simd_d2h(cpu, wide)
}

/// `simd_dd2h`.
pub fn simd_dd2h(cpu: &Cpu, value: f64) -> u16 {
    simd_d2h(cpu, fz_d(cpu, value).to_bits())
}

/// `simd_h2dbits`.
pub fn simd_h2dbits(cpu: &Cpu, half: u16) -> u64 {
    let sign = u64::from(half >> 15) << 63;
    let exp = (half >> 10) & 31;
    let frac = u64::from(half & 0x3ff);
    if exp == 31 && cpu.fpcr & FPCR_AHP == 0 {
        if frac == 0 {
            return sign | 0x7ff0_0000_0000_0000;
        }
        if cpu.fpcr & FPCR_DN != 0 {
            return 0x7ff8_0000_0000_0000;
        }
        return sign | 0x7ff8_0000_0000_0000 | (frac << 42);
    }
    if exp == 0 {
        let signed = if sign != 0 { -1.0f64 } else { 1.0 };
        return (signed * frac as f64 * f64::from_bits((1023 - 24) << 52)).to_bits();
    }
    sign | (u64::from((exp as i32 - 15 + 1023) as u32) << 52) | (frac << 42)
}

/// `simd_h2d`.
pub fn simd_h2d(cpu: &Cpu, half: u16) -> f64 {
    f64::from_bits(simd_h2dbits(cpu, half))
}

/// `simd_h2s`.
pub fn simd_h2s(cpu: &Cpu, half: u16) -> f32 {
    let bits = simd_h2dbits(cpu, half);
    if nan_f64(bits) {
        let low = (bits >> 63) as u32;
        return f32::from_bits((low << 31) | 0x7fc0_0000 | ((bits >> 29) as u32 & 0x3f_ffff));
    }
    f64::from_bits(bits) as f32
}

/// `simd_s2d`.
pub fn simd_s2d(cpu: &Cpu, value: f32) -> f64 {
    let bits = fz_s(cpu, value).to_bits();
    if nan_f32(bits) {
        if cpu.fpcr & FPCR_DN != 0 {
            return f64::from_bits(0x7ff8_0000_0000_0000);
        }
        let sign = u64::from(bits >> 31) << 63;
        let payload = u64::from(bits & 0x3f_ffff) << 29;
        return f64::from_bits(sign | 0x7ff8_0000_0000_0000 | payload);
    }
    f64::from(f32::from_bits(bits))
}

fn cast_f64_to_f32(fpcr: u64, value: f64) -> f32 {
    let value = std::hint::black_box(value);
    if fpcr_rmode(fpcr) == 0 {
        value as f32
    } else {
        with_rounding(fpcr_rmode(fpcr), || std::hint::black_box(value) as f32)
    }
}

/// `simd_d2s`.
pub fn simd_d2s(cpu: &Cpu, value: f64) -> f32 {
    let flushed = fz_d(cpu, value);
    let bits = flushed.to_bits();
    if nan_f64(bits) {
        if cpu.fpcr & FPCR_DN != 0 {
            return f32::from_bits(0x7fc0_0000);
        }
        let sign = (bits >> 63) as u32;
        let payload = (bits >> 29) as u32 & 0x3f_ffff;
        return f32::from_bits((sign << 31) | 0x7fc0_0000 | payload);
    }
    let value = f64::from_bits(bits);
    if cpu.fpcr & FPCR_FZ != 0 && value.abs() < f32::MIN_POSITIVE as f64 && value != 0.0 {
        return f32::from_bits(((bits >> 63) as u32) << 31);
    }
    if simd_directed(cpu) {
        cast_f64_to_f32(cpu.fpcr, value)
    } else {
        value as f32
    }
}

/// `simd_d2s_odd`. Round to odd.
pub fn simd_d2s_odd(cpu: &Cpu, value: f64) -> f32 {
    let bits = fz_d(cpu, value).to_bits();
    if nan_f64(bits) {
        return simd_d2s(cpu, value);
    }
    let value = f64::from_bits(bits);
    if cpu.fpcr & FPCR_FZ != 0 && value.abs() < f32::MIN_POSITIVE as f64 && value != 0.0 {
        return f32::from_bits(((bits >> 63) as u32) << 31);
    }
    let narrow = value as f32;
    if narrow as f64 != value && value == value {
        let mut encoded = narrow.to_bits();
        if (narrow as f64).abs() > value.abs() {
            encoded -= 1;
        }
        return f32::from_bits(encoded | 1);
    }
    narrow
}

/// `sv_fcvtl`. `sz` 0 widens half to single, otherwise single to double. `part` selects the half.
pub fn sv_fcvtl(cpu: &mut Cpu, sz: i32, part: i32, d: i32, n: i32) {
    let source = cpu.vreg(n);
    let result = if sz == 0 {
        let mut lanes = [0.0f32; 4];
        for i in 0..4 {
            let half = lane_get(source, 1, (4 * part + i) as u32) as u16;
            lanes[i as usize] = simd_h2s(cpu, half);
        }
        Vf32::from_lanes(lanes).to_u128()
    } else {
        let mut lanes = [0.0f64; 2];
        for i in 0..2 {
            let bits = lane_get(source, 2, (2 * part + i) as u32) as u32;
            lanes[i as usize] = simd_s2d(cpu, f32::from_bits(bits));
        }
        Vf64::from_lanes(lanes).to_u128()
    };
    cpu.set_vreg(d, result);
}

/// `sv_fcvtn`. `odd` selects round-to-odd for double-to-single. `part` writes the upper or lower half.
pub fn sv_fcvtn(cpu: &mut Cpu, sz: i32, part: i32, odd: bool, d: i32, n: i32) {
    let source = cpu.vreg(n);
    let mut result = if part != 0 {
        u128::from(cpu.vreg(d) as u64)
    } else {
        0
    };
    if sz == 0 {
        for i in 0..4 {
            let bits = lane_get(source, 2, i as u32) as u32;
            let half = u64::from(simd_s2h(cpu, f32::from_bits(bits)));
            lane_set(&mut result, 1, (4 * part + i) as u32, half);
        }
    } else {
        for i in 0..2 {
            let wide = f64::from_bits(lane_get(source, 3, i as u32));
            let narrow = if odd {
                simd_d2s_odd(cpu, wide)
            } else {
                simd_d2s(cpu, wide)
            };
            lane_set(
                &mut result,
                2,
                (2 * part + i) as u32,
                u64::from(narrow.to_bits()),
            );
        }
    }
    cpu.set_vreg(d, result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_round_trips_through_half_and_single() {
        let cpu = Cpu::new();
        assert_eq!(simd_s2h(&cpu, 1.0), 0x3c00);
        assert_eq!(simd_h2s(&cpu, 0x3c00), 1.0);
        assert_eq!(simd_h2d(&cpu, 0x3c00), 1.0);
        assert_eq!(simd_s2d(&cpu, 1.0), 1.0);
        assert_eq!(simd_d2s(&cpu, 1.0), 1.0);
        assert_eq!(simd_d2h(&cpu, 1.0f64.to_bits()), 0x3c00);
    }

    #[test]
    fn signaling_single_nan_widens_to_a_quiet_double() {
        let cpu = Cpu::new();
        let wide = simd_s2d(&cpu, f32::from_bits(0x7f80_0001));
        assert!(wide.is_nan());
        assert_eq!(wide.to_bits() >> 51 & 1, 1);
    }
}
