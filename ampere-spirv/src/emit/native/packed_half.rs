//! Packed native arithmetic under the host's denorm-preserving F16 contract.
use super::*;
use crate::decode::HalfSource;
use rspirv2::core::operands::{Capability, ExecutionMode};
use rspirv2::operand::{IdRef, LiteralInteger};

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Add,
    Multiply,
    Fma,
}

impl Gen {
    pub(super) fn native_packed_half(
        &mut self,
        operation: Operation,
        sources: &[(HalfSource, u32)],
        saturate: bool,
    ) -> Option<u32> {
        if !self.native.as_ref().unwrap().packed_half
            || sources.iter().any(|(source, _)| source.swizzle == 1)
        {
            // Scalar-F32 operands must not be rounded before the arithmetic.
            return None;
        }
        if !self.native.as_ref().unwrap().packed_half_used {
            self.module.capability(Capability::Float16); // Float16
            self.module.capability(Capability::DenormPreserve); // DenormPreserve
            self.module.capability(Capability::RoundingModeRTE); // RoundingModeRTE
            self.native.as_mut().unwrap().packed_half_used = true;
        }
        let half = self.module.type_half();
        let pair = self.module.type_vector(half, 2);
        let mut operands = Vec::with_capacity(sources.len());
        for &(source, mut bits) in sources {
            if source.absolute {
                let magnitude = self.uconst(0x7fff7fff);
                bits = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, bits, magnitude);
            }
            if source.negate {
                let sign = self.uconst(0x80008000);
                bits = spv_binary!(self.module, OpBitwiseXor, self.uint_ty, bits, sign);
            }
            let mut value = self.bitcast(pair, bits);
            if source.swizzle >= 2 {
                let lane = source.swizzle - 2;
                value = spv_result!(self.module, OpVectorShuffle, pair, vector_1: IdRef::from(value), vector_2: IdRef::from(value), components: [LiteralInteger(lane), LiteralInteger(lane)].into_iter().collect());
            }
            operands.push(value);
        }
        let mut value = match operation {
            Operation::Add => spv_binary!(self.module, OpFAdd, pair, operands[0], operands[1]),
            Operation::Multiply => spv_binary!(self.module, OpFMul, pair, operands[0], operands[1]),
            Operation::Fma => self.module.ext(pair, self.glsl, 50, &operands),
        };
        if saturate {
            let zero_h = self.bitcast(pair, self.zero);
            let one_bits = self.uconst(0x3c00_3c00);
            let one_h = self.bitcast(pair, one_bits);
            value = self.module.ext(pair, self.glsl, 80, &[value, zero_h]);
            value = self.module.ext(pair, self.glsl, 79, &[value, one_h]);
        }
        Some(self.bitcast(self.uint_ty, value))
    }

    pub(in crate::emit) fn native_packed_half_modes(&mut self, function: u32) {
        if self.native.as_ref().is_some_and(|n| n.packed_half_used) {
            self.module
                .execution_mode(function, ExecutionMode::DenormPreserve(LiteralInteger(16))); // DenormPreserve
            self.module
                .execution_mode(function, ExecutionMode::RoundingModeRTE(LiteralInteger(16))); // RoundingModeRTE
        }
    }
}
