//! Portable FP / AdvSIMD / crypto / CRC32 lowering.
//!
//! Each encoding becomes a C statement over `Cpu`, calling the helpers in
//! `runtime/simd.h`. Unallocated and later-architecture encodings return
//! [`Unsupported`](crate::Unsupported), except vector SDOT/UDOT and
//! half-precision FABS/FNEG.

mod copy;
mod crypto;
mod emit;
mod fp;
mod fp_misc;
mod imm;
mod indexed;
mod ldst;
mod misc;
mod shift;
mod three;
mod three_fp;

use crate::Unsupported;
use crate::bits::bits;
use crate::simd::emit::{vr, vw};

pub(crate) use fp::crc;
#[cfg(feature = "native")]
pub(crate) use imm::simd_expand_imm;
pub(crate) use imm::vfp_expand_imm;

pub(crate) fn dp(word: u32) -> Result<String, Unsupported> {
    if (word & 0x9fe0_fc00) == 0x0e80_9400 {
        return Ok(format!(
            "sl_dot(c, {}, {}, {}, {}, {});",
            bits(word, 29, 1),
            bits(word, 30, 1),
            bits(word, 0, 5),
            bits(word, 5, 5),
            bits(word, 16, 5)
        ));
    }
    if (word & 0x9fff_fc00) == 0x0ef8_f800 {
        let q = bits(word, 30, 1);
        let u = bits(word, 29, 1);
        let n = bits(word, 5, 5);
        let d = bits(word, 0, 5);
        let x = vr("vu16", n);
        let expr = if u != 0 {
            format!("{x} ^ 0x8000u")
        } else {
            format!("{x} & 0x7fffu")
        };
        return Ok(vw("vu16", q, d, &expr));
    }
    let op0 = bits(word, 28, 4);
    let op1 = bits(word, 23, 2);
    let op2 = bits(word, 19, 4);
    let op3 = bits(word, 10, 9);
    if op0 == 0b0100 && (op1 & 2) == 0 && (op2 & 7) == 5 && (op3 & 0b110000011) == 0b10 {
        return crypto::aes(word);
    }
    if op0 == 0b0101 && (op1 & 2) == 0 && (op2 & 4) == 0 && (op3 & 0b000100011) == 0 {
        return crypto::sha3(word);
    }
    if op0 == 0b0101 && (op1 & 2) == 0 && (op2 & 7) == 5 && (op3 & 0b110000011) == 0b10 {
        return crypto::sha2(word);
    }
    if (op0 & 0b1101) == 0b0101 {
        return scalar(word, op1, op2, op3);
    }
    if (op0 & 0b1011) == 0 && (op1 & 2) == 0 && (op2 & 4) == 0 && (op3 & 0b000100011) == 0 {
        return copy::tbl(word);
    }
    if (op0 & 0b1011) == 0 && (op1 & 2) == 0 && (op2 & 4) == 0 && (op3 & 0b000100011) == 2 {
        return copy::permute(word);
    }
    if (op0 & 0b1011) == 0b0010 && (op1 & 2) == 0 && (op2 & 4) == 0 && (op3 & 0b000100001) == 0 {
        return copy::ext(word);
    }
    if (op0 & 0b1001) == 0 {
        return vector(word, op1, op2, op3);
    }
    if (op0 & 0b0101) == 0b0001 {
        return scalar_fp(word, op1, op2, op3);
    }
    Err(Unsupported::new(format!("fp/simd {word:08x}")))
}

fn scalar(word: u32, op1: u32, op2: u32, op3: u32) -> Result<String, Unsupported> {
    if op1 == 0 && (op2 & 0b1100) == 0 && (op3 & 0b000100001) == 1 {
        return copy::scalar_copy(word);
    }
    if (op1 & 2) == 0 && (op2 & 7) == 4 && (op3 & 0b110000011) == 0b10 {
        return misc::misc2(word, true);
    }
    if (op1 & 2) == 0 && (op2 & 7) == 6 && (op3 & 0b110000011) == 0b10 {
        return fp_misc::scalar_pairwise(word);
    }
    if (op1 & 2) == 0 && (op2 & 4) != 0 && (op3 & 3) == 0 {
        return three_fp::three_diff(word, true);
    }
    if (op1 & 2) == 0 && (op2 & 4) != 0 && (op3 & 1) != 0 {
        return three::three_same(word, true);
    }
    if op1 == 2 && (op3 & 1) != 0 {
        return shift::shift_imm(word, true);
    }
    if (op1 & 2) != 0 && (op3 & 1) == 0 {
        return indexed::indexed(word, true);
    }
    Err(Unsupported::new(format!("simd scalar {word:08x}")))
}

fn vector(word: u32, op1: u32, op2: u32, op3: u32) -> Result<String, Unsupported> {
    if op1 == 0 && (op2 & 0b1100) == 0 && (op3 & 0b000100001) == 1 {
        return copy::copy(word);
    }
    if (op1 & 2) == 0 && (op2 & 4) != 0 && (op3 & 1) != 0 {
        return three::three_same(word, false);
    }
    if (op1 & 2) == 0 && (op2 & 4) != 0 && (op3 & 3) == 0 {
        return three_fp::three_diff(word, false);
    }
    if (op1 & 2) == 0 && (op2 & 7) == 4 && (op3 & 0b110000011) == 0b10 {
        return misc::misc2(word, false);
    }
    if (op1 & 2) == 0 && (op2 & 7) == 6 && (op3 & 0b110000011) == 0b10 {
        return fp_misc::across(word);
    }
    if op1 == 2 && op2 == 0 && (op3 & 1) != 0 {
        return imm::modimm(word);
    }
    if op1 == 2 && op2 != 0 && (op3 & 1) != 0 {
        return shift::shift_imm(word, false);
    }
    if (op1 & 2) != 0 && (op3 & 1) == 0 {
        return indexed::indexed(word, false);
    }
    Err(Unsupported::new(format!("simd vector {word:08x}")))
}

fn scalar_fp(word: u32, op1: u32, op2: u32, op3: u32) -> Result<String, Unsupported> {
    if bits(word, 29, 1) != 0
        || (bits(word, 31, 1) != 0 && ((op1 & 2) != 0 || ((op2 & 4) != 0 && (op3 & 0b111111) != 0)))
    {
        return Err(Unsupported::new("fp M/S"));
    }
    if (op1 & 2) != 0 {
        return fp::dp3(word);
    }
    if (op2 & 4) == 0 {
        return fp::fixed(word);
    }
    if (op3 & 0b111111) == 0 {
        return fp::int_fp(word);
    }
    if (op3 & 0b11111) == 0b10000 {
        return fp::dp1(word);
    }
    if (op3 & 0b1111) == 0b1000 {
        return fp::cmp(word);
    }
    if (op3 & 0b111) == 0b100 {
        return fp::imm(word);
    }
    if (op3 & 3) == 1 {
        return fp::ccmp(word);
    }
    if (op3 & 3) == 2 {
        return fp::dp2(word);
    }
    if (op3 & 3) == 3 {
        return fp::csel(word);
    }
    Err(Unsupported::new("fp op3"))
}

pub(crate) fn load_store(word: u32, pc: u64) -> Result<String, Unsupported> {
    ldst::ldst(word, pc)
}
