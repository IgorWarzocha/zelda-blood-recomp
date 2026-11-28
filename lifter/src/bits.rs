//! Bit fields and FP/SIMD immediate expanders.

pub(crate) fn bits(word: u32, lo: u32, n: u32) -> u32 {
    let mask = if n >= 32 { u32::MAX } else { (1u32 << n) - 1 };
    (word >> lo) & mask
}

pub(crate) fn sext(value: u32, n: u32) -> i64 {
    let value = value as i64;
    let sign = 1i64 << (n - 1);
    if (value & sign) != 0 {
        value - (1i64 << n)
    } else {
        value
    }
}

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

#[cfg(feature = "native")]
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
