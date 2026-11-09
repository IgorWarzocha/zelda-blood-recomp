//! Modified immediate and the immediate expanders.

use crate::Unsupported;
use crate::bits::{bits, hx};
use crate::simd::emit::{u128_lit, vr, vw};

pub(crate) fn vfp_expand_imm(imm8: u32, n: u32) -> u64 {
    let e = if n == 32 { 8 } else { 11 };
    let frac_bits = n - e - 1;
    let sign = (imm8 >> 7) as u64;
    let b6 = (imm8 >> 6) & 1;
    let exp = (((b6 ^ 1) as u64) << (e - 1))
        | ((if b6 == 0 { 0 } else { (1u64 << (e - 3)) - 1 }) << 2)
        | (((imm8 >> 4) & 3) as u64);
    let frac = ((imm8 & 15) as u64) << (frac_bits - 4);
    (sign << (n - 1)) | (exp << frac_bits) | frac
}

pub(crate) fn simd_expand_imm(op: u32, cmode: u32, imm8: u32) -> u64 {
    let c = cmode >> 1;
    let imm8 = imm8 as u64;
    if c == 0 {
        (imm8 << 32) | imm8
    } else if c == 1 {
        ((imm8 << 8) << 32) | (imm8 << 8)
    } else if c == 2 {
        ((imm8 << 16) << 32) | (imm8 << 16)
    } else if c == 3 {
        ((imm8 << 24) << 32) | (imm8 << 24)
    } else if c == 4 {
        (0..4).fold(0u64, |acc, i| acc | (imm8 << (16 * i)))
    } else if c == 5 {
        (0..4).fold(0u64, |acc, i| acc | ((imm8 << 8) << (16 * i)))
    } else if c == 6 {
        let v = if (cmode & 1) == 0 {
            (imm8 << 8) | 0xff
        } else {
            (imm8 << 16) | 0xffff
        };
        (v << 32) | v
    } else if (cmode & 1) == 0 && op == 0 {
        (0..8).fold(0u64, |acc, i| acc | (imm8 << (8 * i)))
    } else if (cmode & 1) == 0 {
        let mut imm = 0u64;
        for i in 0..8 {
            if ((imm8 >> i) & 1) != 0 {
                imm |= 0xff << (8 * i);
            }
        }
        imm
    } else if op == 0 {
        let v = vfp_expand_imm(imm8 as u32, 32);
        (v << 32) | v
    } else {
        vfp_expand_imm(imm8 as u32, 64)
    }
}

pub(crate) fn modimm(word: u32) -> Result<String, Unsupported> {
    let q = bits(word, 30, 1);
    let op = bits(word, 29, 1);
    let cmode = bits(word, 12, 4);
    let o2 = bits(word, 11, 1);
    let d = bits(word, 0, 5);
    let imm8 = (bits(word, 16, 3) << 5) | bits(word, 5, 5);
    if o2 != 0 {
        return Err(Unsupported::new("fmov half imm"));
    }
    if cmode == 15 && op != 0 && q == 0 {
        return Err(Unsupported::new("fmov 1d"));
    }
    let mut imm = simd_expand_imm(op, cmode, imm8);
    if cmode < 12 && cmode % 2 == 1 {
        let src = vr("vu64", d);
        if op != 0 {
            imm = !imm;
            return Ok(vw("vu64", q, d, &format!("{src} & {}", hx(imm))));
        }
        return Ok(vw("vu64", q, d, &format!("{src} | {}", hx(imm))));
    }
    if op != 0 && cmode != 14 && cmode != 15 {
        imm = !imm;
    }
    let value = if q == 0 {
        imm as u128
    } else {
        (imm as u128) | ((imm as u128) << 64)
    };
    Ok(format!("c->v[{d}] = {};", u128_lit(value)))
}
