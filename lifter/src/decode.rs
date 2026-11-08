//! Top-level AArch64 class decode.

use crate::bits::{bits, hx};
use crate::insn::{Insn, Lifter, SimdLowering};
use crate::Unsupported;

impl Lifter {
    /// Lift one instruction at guest address `pc`.
    ///
    /// Integer, branch, system, and integer load/store words become C.
    /// FP and AdvSIMD words follow [`Lifter::simd`]: portable helpers, or one
    /// [`crate::AsmInsn`] for [`crate::emit_asm_batch`]. An unallocated word
    /// at the top level is a trap. A known class this lifter rejects is
    /// [`Unsupported`].
    pub fn lift(&self, word: u32, pc: u64) -> Result<Insn, Unsupported> {
        let class = bits(word, 25, 4);
        if (class & 0b1110) == 0b1000 {
            return crate::dp_imm::dp_imm(word, pc);
        }
        if (class & 0b1110) == 0b1010 {
            return crate::branch::branch_sys(word, pc, self.simd());
        }
        if (class & 0b0101) == 0b0100 {
            return load_store(self, word, pc);
        }
        if (class & 0b0111) == 0b0101 {
            return crate::dp_reg::dp_reg(word, self.simd());
        }
        if (class & 0b0111) == 0b0111 {
            return fp_simd(self, word);
        }
        Ok(Insn::trap(format!("rt_udf(c, {});", hx(pc))))
    }
}

fn load_store(lifter: &Lifter, word: u32, pc: u64) -> Result<Insn, Unsupported> {
    if bits(word, 26, 1) != 0 {
        return match lifter.simd() {
            SimdLowering::C => Ok(Insn::op(crate::simd::load_store(word, pc)?)),
            SimdLowering::Asm => crate::asm::ldst(word, pc),
        };
    }
    crate::ldst::ldst(word, pc)
}

fn fp_simd(lifter: &Lifter, word: u32) -> Result<Insn, Unsupported> {
    match lifter.simd() {
        SimdLowering::C => Ok(Insn::op(crate::simd::dp(word)?)),
        SimdLowering::Asm => Ok(crate::asm::fp_simd(word)),
    }
}

/// [`Lifter::lift`], with [`Unsupported`] turned into `rt_udf`.
///
/// This is what `Module.lift` does for a word that will not lower.
pub fn lift_or_trap(lifter: &Lifter, word: u32, pc: u64) -> Insn {
    match lifter.lift(word, pc) {
        Ok(insn) => insn,
        Err(err) => Insn::trap(format!("rt_udf(c, {}); /* {err} */", hx(pc))),
    }
}
