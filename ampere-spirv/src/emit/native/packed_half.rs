//! Packed native arithmetic under the host's denorm-preserving F16 contract.
use super::*;
use crate::decode::HalfSource;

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
            || saturate
            || sources.iter().any(|(source, _)| source.swizzle == 1)
        {
            // Scalar-F32 operands must not be rounded before the arithmetic;
            // saturation also belongs before the final half rounding.
            return None;
        }
        if !self.native.as_ref().unwrap().packed_half_used {
            self.module.capability_raw(9); // Float16
            self.module.capability_raw(4464); // DenormPreserve
            self.module.capability_raw(4467); // RoundingModeRTE
            self.native.as_mut().unwrap().packed_half_used = true;
        }
        let half = self.module.type_half();
        let pair = self.module.type_vector(half, 2);
        let mut operands = Vec::with_capacity(sources.len());
        for &(source, mut bits) in sources {
            if source.absolute {
                let magnitude = self.uconst(0x7fff7fff);
                bits = self.module.with_id(199, self.uint_ty, &[bits, magnitude]);
            }
            if source.negate {
                let sign = self.uconst(0x80008000);
                bits = self.module.with_id(198, self.uint_ty, &[bits, sign]);
            }
            let mut value = self.bitcast(pair, bits);
            if source.swizzle >= 2 {
                let lane = source.swizzle - 2;
                value = self.module.with_id(79, pair, &[value, value, lane, lane]);
            }
            operands.push(value);
        }
        let value = match operation {
            Operation::Add => self.module.with_id(129, pair, &operands),
            Operation::Multiply => self.module.with_id(133, pair, &operands),
            Operation::Fma => self.module.ext(pair, self.glsl, 50, &operands),
        };
        if matches!(operation, Operation::Add | Operation::Multiply) {
            // Adjacent guest HMUL2/HADD2 instructions each round to half.
            // Removing their register bitcasts must not fuse that boundary.
            self.module.decorate(value, 42, &[]); // NoContraction
        }
        Some(self.bitcast(self.uint_ty, value))
    }

    pub(in crate::emit) fn native_packed_half_modes(&mut self, function: u32) {
        if self.native.as_ref().is_some_and(|n| n.packed_half_used) {
            self.module.execution_mode(function, 4459, &[16]); // DenormPreserve
            self.module.execution_mode(function, 4462, &[16]); // RoundingModeRTE
        }
    }
}
