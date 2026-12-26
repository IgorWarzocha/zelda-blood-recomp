//! Fixed/integer-to-FP casts use the installed nearest hardware mode.
//! Other rounding modes pass only their original integer lanes and FPCR.
use super::{
    a64::{
        fp::IntConversion,
        ir::{Expr, SysReg},
    },
    emit::{Emitter, Temps},
    registers::{clear_upper, tls_offset, vector_offset},
};
use crate::runtime::fp_value::INT_CAST;
use cranelift_codegen::ir::{FuncRef, InstBuilder, Type, Value, condcodes::IntCC, types::*};

impl Emitter<'_, '_> {
    pub(super) fn fp_from_integer(
        &mut self,
        plan: &IntConversion,
        temps: &Temps,
        fallback: FuncRef,
    ) -> Value {
        let integer = if plan.source_wide { I64 } else { I32 };
        let float = if plan.wide { F64 } else { F32 };
        let (source, ty, result) = if plan.lanes == 1 {
            let value = match &plan.source {
                Expr::V { reg, .. } => self.load_cpu(vector_offset(*reg, false)),
                expr => self.expr(expr, temps),
            };
            let value = if plan.source_wide {
                value
            } else {
                self.r32(value)
            };
            (value, integer, float)
        } else {
            let Expr::V { reg, .. } = plan.source else {
                unreachable!()
            };
            let full = plan.source_wide || plan.lanes == 4;
            let value = self.vector_i64(reg, full);
            let (ty, result) = if plan.wide {
                (I64X2, F64X2)
            } else {
                (I32X4, F32X4)
            };
            (self.little_bitcast(ty, value), ty, result)
        };
        // i32 -> f64 is exact for signed and unsigned inputs; scaling a
        // nonzero i32/i64 by at most 2^-64 never reaches a subnormal.
        if plan.wide && !plan.source_wide {
            return self.fp_integer_hardware(plan, source, ty, result);
        }
        let fpcr = self.load_cpu(tls_offset(SysReg::Fpcr));
        let mode = self.b.ins().band_imm_u(fpcr, crate::cpu_abi::FPCR_RM as i64);
        let directed = self.b.ins().icmp_imm_u(IntCC::NotEqual, mode, 0);
        let native = self.b.create_block();
        let exact = self.b.create_block();
        let join = self.b.create_block();
        let output = self.b.append_block_param(join, I64X2);
        self.b.set_cold_block(exact);
        self.b.ins().brif(directed, exact, &[], native, &[]);
        self.b.switch_to_block(native);
        let packed = self.fp_integer_hardware(plan, source, ty, result);
        self.b.ins().jump(join, &[packed.into()]);

        self.b.switch_to_block(exact);
        let packed = self.fp_packed_bits(source);
        let recipe = i64::from(
            INT_CAST
                | (u32::from(plan.source_wide) << 4)
                | (u32::from(plan.unsigned) << 5)
                | (u32::from(plan.wide) << 8)
                | (u32::from(plan.lanes) << 9)
                | (u32::from(plan.fraction) << 12),
        );
        let packed = self.fp_exact(fallback, fpcr, recipe, &[packed]);
        self.b.ins().jump(join, &[packed.into()]);
        self.b.switch_to_block(join);
        output
    }

    fn fp_integer_hardware(
        &mut self,
        plan: &IntConversion,
        source: Value,
        ty: Type,
        out: Type,
    ) -> Value {
        let mut value = if plan.unsigned {
            self.b.ins().fcvt_from_uint(out, source)
        } else {
            self.b.ins().fcvt_from_sint(out, source)
        };
        if plan.fraction != 0 {
            let bias = if plan.wide { 1023 } else { 127 };
            let mantissa = if plan.wide { 52 } else { 23 };
            let bits = (bias - i64::from(plan.fraction)) << mantissa;
            let bits = self.b.ins().iconst(if plan.wide { I64 } else { I32 }, bits);
            let scale = self.little_bitcast(out.lane_type(), bits);
            let scale = if ty.is_vector() {
                self.b.ins().splat(out, scale)
            } else {
                scale
            };
            value = self.b.ins().fmul(value, scale);
        }
        let integer = if plan.wide { I64 } else { I32 };
        let value = if out.is_vector() {
            value
        } else {
            self.little_bitcast(integer, value)
        };
        let bits = self.fp_packed_bits(value);
        if plan.lanes == 2 && !plan.wide {
            clear_upper(self.b, bits)
        } else {
            bits
        }
    }
}
