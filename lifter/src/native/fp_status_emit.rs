//! Operations with no native callback or broad state exchange.
use super::{
    a64::{
        fp_status::{Compare, Destination, ToInt},
        ir::Expr,
        ops::Op,
    },
    emit::{Emitter, Temps},
    registers::{clear_upper, vector_offset},
};
use cranelift_codegen::ir::{InstBuilder, Type, Value, condcodes::FloatCC, types::*};
use std::mem::offset_of;

impl Emitter<'_, '_> {
    pub(super) fn fp_set_flags(&mut self, plan: Compare, temps: &Temps) {
        let result = if let Some((cc, literal)) = plan.conditional {
            let cond = super::a64::ir::op2(Op::Cond, Expr::Nzcv, Expr::Const(u64::from(cc)));
            let condition = self.expr(&cond, temps);
            let yes = self.b.create_block();
            let no = self.b.create_block();
            let join = self.b.create_block();
            let result = self.b.append_block_param(join, I64);
            self.b.ins().brif(condition, yes, &[], no, &[]);
            self.b.switch_to_block(yes);
            let flags = self.fp_compare_flags(plan);
            self.b.ins().jump(join, &[flags.into()]);
            self.b.switch_to_block(no);
            let flags = self.iconst(u64::from(literal) << 28);
            self.b.ins().jump(join, &[flags.into()]);
            self.b.switch_to_block(join);
            result
        } else {
            self.fp_compare_flags(plan)
        };
        self.store_cpu(offset_of!(crate::cpu_abi::Cpu, nzcv), result);
    }

    fn fp_compare_flags(&mut self, p: Compare) -> Value {
        let left = self.load_cpu(vector_offset(p.n, false));
        let right = match p.m {
            Some(m) => self.load_cpu(vector_offset(m, false)),
            None => self.iconst(0),
        };
        if p.conditional.is_none() {
            self.b.def_var(self.cmp[0], left);
            self.b.def_var(self.cmp[1], right);
        }
        let left = self.fp_scalar(left, p.wide);
        let right = self.fp_scalar(right, p.wide);
        // No conversion or exception on the untaken FCCMP arm. Scalar
        // ordered/unordered predicates preserve quiet UCOMI behaviour;
        // DAZ implements architectural FZ on this worker.
        let lt = self.b.ins().fcmp(FloatCC::GreaterThan, right, left);
        let eq_or_un = self.b.ins().fcmp(FloatCC::UnorderedOrEqual, right, left);
        let un = self.b.ins().fcmp(FloatCC::Unordered, right, left);
        let ordered_bits = self.bool64(eq_or_un);
        let unordered_bits = self.bool64(un);
        let z = self.b.ins().isub(ordered_bits, unordered_bits);
        let z = self.b.ins().ishl_imm_u(z, 30);
        let v = self.b.ins().ishl_imm_u(unordered_bits, 28);
        let flags = self.b.ins().bor(z, v);
        let ge_or_un = self.b.ins().bor_imm_u(flags, 0x2000_0000);
        let n = self.iconst(0x8000_0000);
        self.b.ins().select(lt, n, ge_or_un)
    }

    pub(super) fn fp_scalar(&mut self, bits: Value, wide: bool) -> Value {
        if wide {
            self.little_bitcast(F64, bits)
        } else {
            let bits = self.r32(bits);
            self.little_bitcast(F32, bits)
        }
    }

    pub(super) fn fp_to_integer(&mut self, p: ToInt) {
        let ty = if p.wide { I64 } else { I32 };
        let value = if p.count == 1 {
            // An XZR destination discards all bits but the original conversion
            // can still raise masked status, which is not exposed to guest FPSR.
            let bits = self.load_cpu(vector_offset(p.source, false));
            let input = self.fp_scalar(bits, p.source_wide);
            self.fp_saturating_cast(p, ty, input)
        } else {
            let values = self.vector_i64(p.source, p.uses_high());
            if p.source_wide {
                // v3 has no packed f64→64-bit saturating conversion.
                let lo = self.b.ins().extractlane(values, 0);
                let hi = self.b.ins().extractlane(values, 1);
                let lo = self.little_bitcast(F64, lo);
                let hi = self.little_bitcast(F64, hi);
                let lo = self.fp_saturating_cast(p, I64, lo);
                let hi = self.fp_saturating_cast(p, I64, hi);
                let out = self.b.ins().scalar_to_vector(I64X2, lo);
                self.b.ins().insertlane(out, hi, 1)
            } else {
                let input = self.little_bitcast(F32X4, values);
                self.fp_saturating_cast(p, I32X4, input)
            }
        };
        match p.destination {
            Destination::General(31) => {}
            Destination::General(reg) => {
                let bits = if p.wide { value } else { self.z64(value) };
                self.store_cpu(offset_of!(crate::cpu_abi::Cpu, x) + usize::from(reg) * 8, bits);
            }
            Destination::Vector(reg) => {
                let bits = self.fp_packed_bits(value);
                let bits = if p.count == 2 && !p.wide {
                    clear_upper(self.b, bits)
                } else {
                    bits
                };
                self.registers.write_vector(self.b, reg, false, bits);
            }
        }
    }

    fn fp_saturating_cast(&mut self, p: ToInt, ty: Type, input: Value) -> Value {
        let fty = self.b.func.dfg.value_type(input);
        let input = if p.fraction == 0 {
            input
        } else {
            // Multiplying by a positive power of two cannot round below
            // overflow; that overflow saturates identically. DAZ handles
            // signed subnormal inputs before scaling.
            let exponent = u32::from(p.fraction);
            let scale = if p.source_wide {
                self.b
                    .ins()
                    .f64const(f64::from_bits((1023 + u64::from(exponent)) << 52))
            } else {
                self.b
                    .ins()
                    .f32const(f32::from_bits((127 + exponent) << 23))
            };
            let scale = if fty.is_vector() {
                self.b.ins().splat(fty, scale)
            } else {
                scale
            };
            self.b.ins().fmul(input, scale)
        };
        let rounded = match p.round {
            0 => self.b.ins().nearest(input),
            1 => self.b.ins().ceil(input),
            2 => self.b.ins().floor(input),
            3 => input, // the saturating conversion itself truncates
            _ => unreachable!(),
        };
        if p.unsigned {
            self.b.ins().fcvt_to_uint_sat(ty, rounded)
        } else {
            self.b.ins().fcvt_to_sint_sat(ty, rounded)
        }
    }
}
