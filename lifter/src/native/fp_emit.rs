//! Only certified nearest/gradual arithmetic reaches the native FP ALU.
//! The exceptional arm consumes the same architectural values, not a Cpu,
//! so neither arm can publish state, call services or invalidate other SSA.
use super::{
    a64::{
        fp::{Arithmetic, Lane},
        ir::SysReg,
    },
    emit::Emitter,
    registers::{tls_offset, vector_offset},
};
use crate::runtime::{FP_VALUE_OPERANDS, FP_VALUE_OUTPUT, FP_VALUE_WORDS};
use cpu::Fop;
use cranelift_codegen::ir::{
    Endianness, FuncRef, InstBuilder, MemFlagsData, Type, Value,
    condcodes::{FloatCC, IntCC},
    types::*,
};

impl Emitter<'_, '_> {
    pub(super) fn fp_arithmetic(&mut self, plan: &Arithmetic, fallback: FuncRef) -> [Value; 2] {
        let scalar = plan.lanes == 1;
        let (i, iv, fv, exp, sign) = if plan.wide {
            (
                I64,
                if scalar { I64 } else { I64X2 },
                if scalar { F64 } else { F64X2 },
                0x7ff0_0000_0000_0000i64,
                i64::MIN,
            )
        } else {
            (
                I32,
                if scalar { I32 } else { I32X4 },
                if scalar { F32 } else { F32X4 },
                0x7f80_0000,
                0x8000_0000,
            )
        };
        let fpcr = self.load_cpu(tls_offset(SysReg::Fpcr));
        let mode = self
            .b
            .ins()
            .band_imm_u(fpcr, (cpu::FPCR_FZ | cpu::FPCR_RM) as i64);
        let bad_mode = self.b.ins().icmp_imm_u(IntCC::NotEqual, mode, 0);
        let lanes = usize::from(plan.lanes);
        let mut args = Vec::new();
        let mut bad_lanes = None;
        let exp_mask = self.fp_mask(iv, exp);
        for (index, operand) in plan.operands.iter().enumerate() {
            if operand[0].is_none() {
                break;
            }
            let pad = if plan.op == Fop::Div && index == 1 {
                if plan.wide {
                    1.0f64.to_bits()
                } else {
                    u64::from(1.0f32.to_bits())
                }
            } else {
                0
            };
            let value = self.fp_operand(operand, plan, i, pad);
            if matches!(plan.op, Fop::Max | Fop::Min | Fop::Maxnm | Fop::Minnm) {
                // Also leave host-flag behaviour for subnormal comparisons
                // to the owning helper; no speculative min/max on these.
                let magnitude = self.fp_mask(iv, !sign);
                let magnitude = self.b.ins().band(value, magnitude);
                let min_normal = self.fp_mask(iv, if plan.wide { 1 << 52 } else { 1 << 23 });
                let tiny = self
                    .b
                    .ins()
                    .icmp(IntCC::UnsignedLessThan, magnitude, min_normal);
                let zero = self.fp_mask(iv, 0);
                let nonzero = self.b.ins().icmp(IntCC::NotEqual, magnitude, zero);
                let denormal = self.b.ins().band(tiny, nonzero);
                bad_lanes = Some(self.merge_fp_reject(bad_lanes, denormal));
            }
            let exponent = self.b.ins().band(value, exp_mask);
            let nonfinite = self.b.ins().icmp(IntCC::Equal, exponent, exp_mask);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, nonfinite));
            args.push(value);
        }
        if plan.op == Fop::Div {
            let mag = self.fp_mask(iv, !sign);
            let den = self.b.ins().band(args[1], mag);
            let zero = self.fp_mask(iv, 0);
            let invalid = self.b.ins().icmp(IntCC::Equal, den, zero);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, invalid));
        }
        if plan.op == Fop::Sqrt {
            // Negative zero is legal, but the exact arm already preserves it.
            let zero = self.fp_mask(iv, 0);
            let invalid = self.b.ins().icmp(IntCC::SignedLessThan, args[0], zero);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, invalid));
        }
        let bad_lanes = bad_lanes.unwrap();
        let bad_value = if scalar {
            bad_lanes
        } else {
            self.b.ins().vany_true(bad_lanes)
        };
        let reject = self.b.ins().bor(bad_mode, bad_value);
        let fast = self.b.create_block();
        let slow = self.b.create_block();
        let join = self.b.create_block();
        let lo = self.b.append_block_param(join, I64);
        let hi = self.b.append_block_param(join, I64);
        self.b.set_cold_block(slow);
        self.b.ins().brif(reject, slow, &[], fast, &[]);
        self.b.switch_to_block(fast);
        let floats: Vec<_> = args
            .iter()
            .map(|&a| self.b.ins().bitcast(fv, MemFlagsData::new(), a))
            .collect();
        let a = floats[0];
        let b = floats.get(1).copied().unwrap_or(a);
        let v = match plan.op {
            Fop::Add => self.b.ins().fadd(a, b),
            Fop::Sub => self.b.ins().fsub(a, b),
            Fop::Mul | Fop::Mulx => self.b.ins().fmul(a, b),
            Fop::Nmul => {
                let product = self.b.ins().fmul(a, b);
                self.b.ins().fneg(product)
            }
            Fop::Div => self.b.ins().fdiv(a, b),
            Fop::Abd => {
                let delta = self.b.ins().fsub(a, b);
                self.b.ins().fabs(delta)
            }
            Fop::Sqrt => self.b.ins().sqrt(a),
            Fop::Madd => self.b.ins().fma(b, floats[2], a),
            Fop::Max | Fop::Maxnm | Fop::Min | Fop::Minnm => {
                let max = matches!(plan.op, Fop::Max | Fop::Maxnm);
                let earlier = self.b.ins().fcmp(
                    if max {
                        FloatCC::GreaterThan
                    } else {
                        FloatCC::LessThan
                    },
                    a,
                    b,
                );
                let equal = self.b.ins().fcmp(FloatCC::Equal, a, b);
                let tied = if max {
                    self.b.ins().band(args[0], args[1])
                } else {
                    self.b.ins().bor(args[0], args[1])
                };
                let picked = self.fp_select(earlier, args[0], args[1], scalar);
                let v = self.fp_select(equal, tied, picked, scalar);
                self.b.ins().bitcast(fv, MemFlagsData::new(), v)
            }
            _ => unreachable!("admitted FP arithmetic"),
        };
        let packed = if scalar {
            let lo = self.b.ins().bitcast(i, MemFlagsData::new(), v);
            [if plan.wide { lo } else { self.z64(lo) }, self.iconst(0)]
        } else {
            let bits = self.little_bitcast(I64X2, v);
            [
                self.b.ins().extractlane(bits, 0),
                if lanes * (if plan.wide { 64 } else { 32 }) == 128 {
                    self.b.ins().extractlane(bits, 1)
                } else {
                    self.iconst(0)
                },
            ]
        };
        self.b.ins().jump(join, &packed.map(Into::into));
        self.b.switch_to_block(slow);
        let recipe = plan.op as i64 | i64::from(plan.wide) << 8 | i64::from(plan.lanes) << 9;
        let recipe = self.b.ins().iconst(I32, recipe);
        let zero = self.iconst(0);
        let mut input = [[zero; 2]; FP_VALUE_OPERANDS];
        for (value, arg) in input.iter_mut().zip(args) {
            let (lo, hi) = if scalar {
                (if plan.wide { arg } else { self.z64(arg) }, zero)
            } else {
                let bits = self.little_bitcast(I64X2, arg);
                (
                    self.b.ins().extractlane(bits, 0),
                    self.b.ins().extractlane(bits, 1),
                )
            };
            *value = [lo, hi];
        }
        let slot = *self.fp_slow_slot.get_or_insert_with(|| {
            use cranelift_codegen::ir::{StackSlotData, StackSlotKind};
            self.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (FP_VALUE_WORDS * 8) as u32,
                3,
            ))
        });
        for (index, value) in input.into_iter().flatten().enumerate() {
            self.b
                .ins()
                .stack_store(I64, value, slot, (index * 8) as i32);
        }
        let storage = self.b.ins().stack_addr(I64, slot, 0);
        self.b.ins().call(fallback, &[fpcr, recipe, storage]);
        let [part0, part1] = [FP_VALUE_OUTPUT, FP_VALUE_OUTPUT + 1]
            .map(|index| self.b.ins().stack_load(I64, I64, slot, (index * 8) as i32));
        self.b.ins().jump(join, &[part0.into(), part1.into()]);
        self.b.switch_to_block(join);
        [lo, hi]
    }

    fn fp_mask(&mut self, ty: Type, bits: i64) -> Value {
        let lane = self.b.ins().iconst(ty.lane_type(), bits);
        if ty.is_vector() {
            self.b.ins().splat(ty, lane)
        } else {
            lane
        }
    }

    fn merge_fp_reject(&mut self, previous: Option<Value>, lanes: Value) -> Value {
        previous.map_or(lanes, |old| self.b.ins().bor(old, lanes))
    }

    fn fp_select(&mut self, mask: Value, a: Value, b: Value, scalar: bool) -> Value {
        if scalar {
            self.b.ins().select(mask, a, b)
        } else {
            self.b.ins().bitselect(mask, a, b)
        }
    }

    fn fp_operand(
        &mut self,
        operands: &[Option<Lane>; 4],
        plan: &Arithmetic,
        ty: Type,
        pad: u64,
    ) -> Value {
        let lanes = plan.lanes as usize;
        let lane_mask = if plan.wide { i64::MIN } else { 0x8000_0000 };
        let get = |this: &mut Self, lane: Lane| {
            let halves = if plan.wide { 1 } else { 2 };
            let off = vector_offset(lane.reg, lane.index >= halves);
            let raw = this.load_cpu(off);
            let raw = if plan.wide {
                raw
            } else {
                let raw = if lane.index & 1 == 0 {
                    raw
                } else {
                    this.b.ins().ushr_imm_u(raw, 32)
                };
                this.r32(raw)
            };
            if lane.negate {
                this.b.ins().bxor_imm_s(raw, lane_mask)
            } else {
                raw
            }
        };
        let first = operands[0].unwrap();
        if lanes == 1 {
            return get(self, first);
        }
        let vector = if plan.wide { I64X2 } else { I32X4 };
        let sequential = operands[..lanes].iter().enumerate().all(|(i, lane)| {
            lane.is_some_and(|lane| {
                lane.reg == first.reg && lane.index as usize == i && lane.negate == first.negate
            })
        });
        if sequential && (!plan.wide && lanes == 4 || plan.wide && lanes == 2 || pad == 0) {
            let value = self.vector_i64(first.reg, plan.wide || lanes == 4);
            let value = self.little_bitcast(vector, value);
            if !first.negate {
                return value;
            }
            let sign = if !plan.wide && lanes == 2 {
                let low = self.iconst(0x8000_0000_8000_0000);
                let mask = self.b.ins().scalar_to_vector(I64X2, low);
                self.little_bitcast(vector, mask)
            } else {
                self.fp_mask(vector, lane_mask)
            };
            return self.b.ins().bxor(value, sign);
        }
        if lanes == vector.lane_count() as usize
            && operands[..lanes].iter().all(|&lane| lane == Some(first))
        {
            let one = get(self, first);
            return self.b.ins().splat(vector, one);
        }
        // A half-width indexed operation must not evaluate an inactive copy
        // of a real operand. Pad with +0, or a +1 divisor.
        let fill = self.b.ins().iconst(ty, pad as i64);
        let mut v = self.b.ins().splat(vector, fill);
        for (i, lane) in operands[..lanes].iter().enumerate() {
            let value = get(self, lane.unwrap());
            v = self.b.ins().insertlane(v, value, i as u8);
        }
        v
    }

    pub(super) fn vector_i64(&mut self, reg: u8, wide: bool) -> Value {
        let lo = self.load_cpu(vector_offset(reg, false));
        let value = self.b.ins().scalar_to_vector(I64X2, lo);
        if wide {
            let hi = self.load_cpu(vector_offset(reg, true));
            self.b.ins().insertlane(value, hi, 1)
        } else {
            value
        }
    }

    pub(super) fn little_bitcast(&mut self, ty: Type, value: Value) -> Value {
        // AArch64 lane 0 is the least significant word in this Cpu ABI.
        self.b.ins().bitcast(
            ty,
            MemFlagsData::new().with_endianness(Endianness::Little),
            value,
        )
    }
}
