//! Denormal execution modes apply to an entire entry point, not one guest ALU.
use super::*;
use rspirv2::core::operands::{Capability, ExecutionMode};
use rspirv2::operand::LiteralInteger;

pub(super) fn module_flush_safe(guest: &Guest, insts: &[Inst]) -> bool {
    // Graphics wrappers and native instruction helpers can perform F32 work
    // absent from the typed ALU stream. Only these compute operations prove
    // that every floating operation belongs to an FTZ instruction. Unknown
    // operations retain instruction-local flushing, not a global mode change.
    guest.stage == Stage::Compute
        && insts.iter().all(|inst| match inst {
            Inst::Alu { op, scale, .. } => match op {
                Alu::FMulDnz { flush: true } | Alu::FFmaDnz { flush: true } => {
                    matches!(scale, 0 | 4)
                }
                Alu::IAdd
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
                _ => false,
            },
            Inst::Nop
            | Inst::ZeroRegs { .. }
            | Inst::Exit { .. }
            | Inst::Branch { .. }
            | Inst::Indirect { .. }
            | Inst::SetPred {
                floating: false, ..
            }
            | Inst::Sel {
                floating: false, ..
            }
            | Inst::Mem { .. }
            | Inst::Special { .. }
            | Inst::Barrier
            | Inst::Plop { .. }
            | Inst::Ldc { .. }
            | Inst::Swz { .. }
            | Inst::Prmt { .. }
            | Inst::Shuffle { .. } => true,
            _ => false,
        })
}

impl Gen {
    pub(in crate::emit) fn dnz_uses_declared_flush(&mut self) -> bool {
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
