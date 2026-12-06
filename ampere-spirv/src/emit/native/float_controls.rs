//! Denormal execution modes apply to an entire entry point, not one guest ALU.
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::{Capability, ExecutionMode};
use rspirv2::operand::LiteralInteger;

/// True when enabling `DenormFlushToZero 32` on the module preserves the guest
/// contract of every instruction in the shader.
pub(super) fn module_flush_safe(_guest: &Guest, insts: &[Inst]) -> bool {
    insts.iter().all(|inst| match inst {
        Inst::Alu { op, scale, .. } => match op {
            Alu::FMulDnz { flush } => *flush && matches!(scale, 0 | 4),
            Alu::FFmaDnz { flush } => *flush,
            // Both `directed_fmul` and `fma_rtz` run purely in integer bitspace
            // (including `.abs`/`.neg` via `float_operand_bits`), so enabling
            // module-wide `DenormFlushToZero 32` cannot alter their behavior.
            Alu::FMulDirected { .. } | Alu::FFmaRtz => true,
            Alu::FloatSet { flush, .. } => *flush,
            // F2I handles !flush directed rounding in integer bitspace before
            // float rounding, and NearestEven/Trunc round F32 subnormals to 0.
            // Unpacked F16 values (>= 2^-24) are always normal in F32.
            Alu::F2I(_)
            | Alu::I2F(_)
            | Alu::FMul
            | Alu::FAdd
            | Alu::FFma
            | Alu::FMin
            | Alu::FMax
            | Alu::Mufu { .. }
            | Alu::Frnd { .. }
            | Alu::PackF16 { .. }
            | Alu::F2ip { .. }
            | Alu::IAdd
            | Alu::IMulAdd
            | Alu::Shl
            | Alu::Shr
            | Alu::Sar
            | Alu::Lop3 { .. }
            | Alu::IMnmx { .. }
            | Alu::MulHi
            | Alu::Extend { .. }
            | Alu::LeaHi
            | Alu::IAbs
            | Alu::Popc { .. }
            | Alu::Flo { .. }
            | Alu::BitRev
            | Alu::Redux => true,
        },
        Inst::SetPred {
            floating: true,
            cmp,
            ..
        } => matches!(cmp, Cmp::Float { flush: true, .. }),
        Inst::Native { word, .. } => native_inst_flush_safe(*word),
        // Untyped moves/selects/loads/stores/texture/attribute/control ops do
        // not rely on F32 denormal preservation.
        Inst::Nop
        | Inst::ZeroRegs { .. }
        | Inst::Exit { .. }
        | Inst::Kill { .. }
        | Inst::Branch { .. }
        | Inst::Indirect { .. }
        | Inst::SetPred {
            floating: false, ..
        }
        | Inst::Sel { .. }
        | Inst::Mem { .. }
        | Inst::Tex { .. }
        | Inst::Ipa { .. }
        | Inst::AttrLoad { .. }
        | Inst::AttrStore { .. }
        | Inst::Special { .. }
        | Inst::Barrier
        | Inst::Plop { .. }
        | Inst::Ldc { .. }
        | Inst::Swz { .. }
        | Inst::Prmt { .. }
        | Inst::TexSize { .. }
        | Inst::Shuffle { .. }
        | Inst::Gather { .. }
        | Inst::QueryLod { .. }
        | Inst::TexGrad { .. }
        | Inst::Fetch { .. }
        | Inst::R2p { .. }
        | Inst::P2r { .. }
        | Inst::Vote { .. }
        | Inst::Local { .. }
        | Inst::CBufLoad { .. }
        | Inst::Atom { .. }
        | Inst::Match { .. }
        | Inst::Transpose { .. } => true,
    })
}

fn native_inst_flush_safe(word: Word) -> bool {
    match word.opcode() {
        // FMNMX: bit 80 is explicit .FTZ.
        0x209 | 0x809 | 0xa09 | 0xc09 => word.bits(80, 1) != 0,
        // HSETP2: unpacked F16 lanes are always normal in F32; only a scalar
        // F32 source (swizzle == 1) without .FTZ observes F32 denormals.
        0x234 | 0x434 | 0x634 => word.bits(80, 1) != 0 || !native_half_scalar_f32(word),
        // HMUL2: bit 76 (.FMZ) or bit 80 (.FTZ) flushes; pure F16 lanes stay
        // normal in F32 (>= 2^-48) or run under independent DenormPreserve 16.
        0x232 | 0x832 | 0xa32 => {
            word.bits(76, 1) != 0 || word.bits(80, 1) != 0 || !native_half_scalar_f32(word)
        }
        _ => true,
    }
}

fn native_half_scalar_f32(word: Word) -> bool {
    let a_f32 = crate::decode::half_source(word, 0).is_ok_and(|source| source.swizzle == 1);
    let b_f32 = match word.opcode() {
        0x434 => false,
        0x634 => word.bits(60, 2) == 1,
        _ => crate::decode::half_source(word, 1).is_ok_and(|source| source.swizzle == 1),
    };
    a_f32 || b_f32
}

impl Gen {
    pub(in crate::emit) fn uses_declared_flush(&mut self) -> bool {
        if !self.native.as_ref().is_some_and(|n| n.denorm_flush_32) {
            return false;
        }
        if self.native.as_ref().is_some_and(|n| !n.denorm_flush_used) {
            self.native.as_mut().unwrap().denorm_flush_used = true;
            self.module.capability(Capability::DenormFlushToZero); // DenormFlushToZero
        }
        true
    }

    pub(in crate::emit) fn native_denorm_flush_mode(&mut self, function: u32) {
        if self.native.as_ref().is_some_and(|n| n.denorm_flush_used) {
            self.module.execution_mode(
                function,
                ExecutionMode::DenormFlushToZero(LiteralInteger(32)),
            ); // DenormFlushToZero
        }
    }
}
