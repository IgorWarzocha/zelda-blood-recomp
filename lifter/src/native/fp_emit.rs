//! The native ALU borrows the bridge's guest FP mode after proving that it
//! implements the instruction's exact scalar or packed rounding behaviour.
//! The exact fallback consumes values and FPCR, never a published Cpu.
use super::{
    a64::{
        fp::{Arithmetic, Lane, Operation},
        ir::SysReg,
    },
    emit::Emitter,
    registers::{clear_upper, tls_offset, vector_offset},
};
use crate::runtime::{FP_ESTIMATE_BASE, FP_VALUE_OUTPUT, FP_VALUE_WORDS};
use cpu::Fop;
use cranelift_codegen::ir::{
    Endianness, FuncRef, InstBuilder, MemFlagsData, Type, Value,
    condcodes::{FloatCC, IntCC},
    types::*,
};

#[derive(Clone, Copy)]
struct Source {
    reg: u8,
    halves: u8,
}

impl Emitter<'_, '_> {
    pub(super) fn fp_arithmetic(&mut self, plan: &Arithmetic, fallback: FuncRef) -> Value {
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
        let shape = i64::from(plan.wide) << 8 | i64::from(plan.lanes) << 9;
        let op = match plan.op {
            Operation::Math(op) => op,
            Operation::Estimate(kind) => {
                // ARM's exact estimate table is not an x86 approximation.
                let value = self.fp_operand(&plan.operands[0], plan, i, 0);
                let value = self.fp_packed_bits(value);
                let recipe = shape | i64::from(FP_ESTIMATE_BASE + kind as u32);
                return self.fp_exact(fallback, fpcr, recipe, &[value]);
            }
        };
        let multiply = matches!(op, Fop::Mul | Fop::Mulx | Fop::Nmul);
        // For add/sub/absolute difference, a value near the smallest
        // normal is exact: same-sign additions are above it, and close
        // nonzero magnitudes cancel exactly. Sqrt of any nonzero input
        // is above that boundary. The bridge installs DAZ and FTZ, which
        // handle signed zero inputs and outputs for these operations.
        // RECPS can cancel around 2, but its exact product has at most
        // 2*p bits there. The closest nonzero difference is still normal.
        let admit_fz =
            multiply || matches!(op, Fop::Add | Fop::Sub | Fop::Abd | Fop::Sqrt | Fop::Recps);
        let mode_mask = cpu::FPCR_RM | if admit_fz { 0 } else { cpu::FPCR_FZ };
        let mode = self.b.ins().band_imm_u(fpcr, mode_mask as i64);
        let bad_mode = self.b.ins().icmp_imm_u(IntCC::NotEqual, mode, 0);
        let lanes = usize::from(plan.lanes);
        let mut args = Vec::new();
        let mut bad_lanes = None;
        let mut product_exp = [None; 2];
        let exp_mask = self.fp_mask(iv, exp);
        for (index, operand) in plan.operands.iter().enumerate() {
            if operand[0].is_none() {
                break;
            }
            let pad = if op == Fop::Div && index == 1 {
                if plan.wide {
                    1.0f64.to_bits()
                } else {
                    u64::from(1.0f32.to_bits())
                }
            } else {
                0
            };
            let value = self.fp_operand(operand, plan, i, pad);
            if matches!(op, Fop::Max | Fop::Min | Fop::Maxnm | Fop::Minnm) {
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
            if multiply || op == Fop::Rsqrts {
                product_exp[index] = Some(exponent);
            }
            let nonfinite = self.b.ins().icmp(IntCC::Equal, exponent, exp_mask);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, nonfinite));
            args.push(value);
        }
        if op == Fop::Div {
            let mag = self.fp_mask(iv, !sign);
            let den = self.b.ins().band(args[1], mag);
            let zero = self.fp_mask(iv, 0);
            let invalid = self.b.ins().icmp(IntCC::Equal, den, zero);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, invalid));
        }
        if op == Fop::Sqrt {
            // Negative zero is legal, but the exact arm already preserves it.
            let zero = self.fp_mask(iv, 0);
            let invalid = self.b.ins().icmp(IntCC::SignedLessThan, args[0], zero);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, invalid));
        }
        if multiply {
            let [ea, eb] = product_exp.map(Option::unwrap);
            let small_fz = self.fp_product_boundary(ea, eb, fpcr, iv);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, small_fz));
        }
        if op == Fop::Rsqrts {
            // The gradual nearest path first forms a*b+3. Admit only a
            // product bounded below overflow, before executing that FMA.
            // Other modes and possible overflow keep the rescaled helper.
            let [ea, eb] = product_exp.map(Option::unwrap);
            let bound = if plan.wide {
                3066u64 << 52
            } else {
                378u64 << 23
            };
            let bound = self.fp_mask(iv, bound as i64);
            let sum = self.b.ins().iadd(ea, eb);
            let too_large = self.b.ins().icmp(IntCC::UnsignedGreaterThan, sum, bound);
            bad_lanes = Some(self.merge_fp_reject(bad_lanes, too_large));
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
        let result = self.b.append_block_param(join, I64X2);
        self.b.set_cold_block(slow);
        self.b.ins().brif(reject, slow, &[], fast, &[]);
        self.b.switch_to_block(fast);
        let floats: Vec<_> = args
            .iter()
            .map(|&a| self.b.ins().bitcast(fv, MemFlagsData::new(), a))
            .collect();
        let a = floats[0];
        let b = floats.get(1).copied().unwrap_or(a);
        let v = match op {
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
            Fop::Recps => {
                let two = self.fp_constant(fv, 2.0);
                self.b.ins().fma(a, b, two)
            }
            Fop::Rsqrts => {
                let three = self.fp_constant(fv, 3.0);
                let half = self.fp_constant(fv, 0.5);
                let step = self.b.ins().fma(a, b, three);
                self.b.ins().fmul(step, half)
            }
            Fop::Max | Fop::Maxnm | Fop::Min | Fop::Minnm => {
                let max = matches!(op, Fop::Max | Fop::Maxnm);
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
        };
        let packed = if scalar {
            let lo = self.b.ins().bitcast(i, MemFlagsData::new(), v);
            let lo = if plan.wide { lo } else { self.z64(lo) };
            self.b.ins().scalar_to_vector(I64X2, lo)
        } else {
            let bits = self.little_bitcast(I64X2, v);
            if lanes * (if plan.wide { 64 } else { 32 }) == 128 {
                bits
            } else {
                clear_upper(self.b, bits)
            }
        };
        self.b.ins().jump(join, &[packed.into()]);
        self.b.switch_to_block(slow);
        let recipe = shape | op as i64;
        let args: Vec<_> = args
            .into_iter()
            .map(|arg| self.fp_packed_bits(arg))
            .collect();
        let packed = self.fp_exact(fallback, fpcr, recipe, &args);
        self.b.ins().jump(join, &[packed.into()]);
        self.b.switch_to_block(join);
        result
    }

    pub(super) fn fp_packed_bits(&mut self, input: Value) -> Value {
        match self.b.func.dfg.value_type(input) {
            I32 => {
                let lo = self.z64(input);
                self.b.ins().scalar_to_vector(I64X2, lo)
            }
            I64 => self.b.ins().scalar_to_vector(I64X2, input),
            _ => self.little_bitcast(I64X2, input),
        }
    }

    pub(super) fn fp_exact(
        &mut self,
        fallback: FuncRef,
        fpcr: Value,
        recipe: i64,
        args: &[Value],
    ) -> Value {
        let recipe = self.b.ins().iconst(I32, recipe);
        let slot = *self.fp_slow_slot.get_or_insert_with(|| {
            use cranelift_codegen::ir::{StackSlotData, StackSlotKind};
            self.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                (FP_VALUE_WORDS * 8) as u32,
                3,
            ))
        });
        let storage = self.b.ins().stack_addr(I64, slot, 0);
        for (index, &bits) in args.iter().enumerate() {
            self.b
                .ins()
                .store(MemFlagsData::trusted(), bits, storage, (index * 16) as i32);
        }
        self.b.ins().call(fallback, &[fpcr, recipe, storage]);
        self.b.ins().load(
            I64X2,
            MemFlagsData::trusted(),
            storage,
            (FP_VALUE_OUTPUT * 8) as i32,
        )
    }

    pub(super) fn fp_ordered_mask(
        &mut self,
        ty: Type,
        a: Value,
        b: Value,
        relation: FloatCC,
        absolute: bool,
    ) -> Value {
        // Comparisons never round. The bridge's DAZ setting implements
        // FZ signed zero before either scalar or AVX packed comparison.
        let floats = match ty {
            I32 => F32,
            I64 => F64,
            I32X4 => F32X4,
            I64X2 => F64X2,
            _ => unreachable!("admitted floating compare lanes"),
        };
        let to_float = |e: &mut Self, bits| e.little_bitcast(floats, bits);
        let (a, b) = if absolute {
            let keep = self.fp_mask(ty, !(1i64 << (ty.lane_bits() - 1)));
            (self.b.ins().band(a, keep), self.b.ins().band(b, keep))
        } else {
            (a, b)
        };
        if ty == I32 {
            // The exact f32 helper uses packed EQ/LT/LE predicates even
            // for a scalar lane. Preserve their signaling behaviour with
            // +0 in the unused lanes.
            let x = self.b.ins().scalar_to_vector(I32X4, a);
            let y = self.b.ins().scalar_to_vector(I32X4, b);
            let x = self.little_bitcast(F32X4, x);
            let y = self.little_bitcast(F32X4, y);
            let mask = self.b.ins().fcmp(relation, x, y);
            return self.b.ins().extractlane(mask, 0);
        }
        let x = to_float(self, a);
        let y = to_float(self, b);
        if !ty.is_vector() {
            let predicate = self.b.ins().fcmp(relation, x, y);
            let ones = self.fp_mask(ty, -1);
            let zero = self.fp_mask(ty, 0);
            return self.b.ins().select(predicate, ones, zero);
        }
        if ty == I32X4 || relation == FloatCC::Equal {
            return self.b.ins().fcmp(relation, x, y);
        }
        // The v3 backend uses signaling LT/LE predicates. The original
        // f64 lane comparison used quiet UCOMISD: classify with a quiet
        // unordered compare (including sNaN status), then mask out NaNs.
        let unordered = self.b.ins().fcmp(FloatCC::Unordered, x, y);
        let a = self.b.ins().band_not(a, unordered);
        let b = self.b.ins().band_not(b, unordered);
        let x = to_float(self, a);
        let y = to_float(self, b);
        let ordered = self.b.ins().fcmp(relation, x, y);
        self.b.ins().band_not(ordered, unordered)
    }

    fn fp_product_boundary(&mut self, a: Value, b: Value, fpcr: Value, ty: Type) -> Value {
        // The sum of the unbiased exponents bounds the exact product
        // below: mantissas of normal inputs are >= 1. Exponent zero is
        // signed zero under DAZ. Infinity/NaN are covered by the old guard.
        let cutoff = self.b.ins().band_imm_u(fpcr, cpu::FPCR_FZ as i64);
        // At the smallest normal product the biased sum is 128 for f32
        // or 1024 for f64. Shift FPCR.FZ into that single exponent bit;
        // zero is a trivially satisfied lower bound in gradual mode.
        let shift = if ty.lane_type() == I32 { 6 } else { 38 };
        let cutoff = self.b.ins().ishl_imm_u(cutoff, shift);
        let cutoff = if ty.lane_type() == I32 {
            self.r32(cutoff)
        } else {
            cutoff
        };
        let cutoff = if ty.is_vector() {
            self.b.ins().splat(ty, cutoff)
        } else {
            cutoff
        };
        let sum = self.b.ins().iadd(a, b);
        let near = self.b.ins().icmp(IntCC::UnsignedLessThan, sum, cutoff);
        let min = self.b.ins().umin(a, b);
        let zero = self.fp_mask(ty, 0);
        let normal = self.b.ins().icmp(IntCC::NotEqual, min, zero);
        self.b.ins().band(near, normal)
    }

    fn fp_mask(&mut self, ty: Type, bits: i64) -> Value {
        let lane = self.b.ins().iconst(ty.lane_type(), bits);
        if ty.is_vector() {
            self.b.ins().splat(ty, lane)
        } else {
            lane
        }
    }

    fn fp_constant(&mut self, ty: Type, value: f64) -> Value {
        let lane = if ty.lane_type() == F64 {
            self.b.ins().f64const(value)
        } else {
            self.b.ins().f32const(value as f32)
        };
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

    pub(super) fn vector_i64(&mut self, reg: u8, wide: bool) -> Value {
        self.registers.read_vector(self.b, reg, wide)
    }

    pub(super) fn little_bitcast(&mut self, ty: Type, value: Value) -> Value {
        // AArch64 lane 0 is the least significant word in this Cpu ABI.
        self.b.ins().bitcast(
            ty,
            MemFlagsData::new().with_endianness(Endianness::Little),
            value,
        )
    }

    // Route decoded inputs in SIMD rather than visiting each lane via a GPR.
    fn fp_operand(
        &mut self,
        operands: &[Option<Lane>; 4],
        plan: &Arithmetic,
        ty: Type,
        pad: u64,
    ) -> Value {
        let lanes = usize::from(plan.lanes);
        let first = operands[0].unwrap();
        let size = if plan.wide { 3 } else { 2 };
        let sign_mask = 1i64 << ((8 << size) - 1);
        if lanes == 1 {
            let value = self.read_vector_lane(first.reg, size, first.index);
            return if first.negate {
                self.b.ins().bxor_imm_s(value, sign_mask)
            } else {
                value
            };
        }
        let vector = if plan.wide { I64X2 } else { I32X4 };
        let sequential = operands[..lanes].iter().enumerate().all(|(i, lane)| {
            lane.is_some_and(|lane| lane.reg == first.reg && lane.index as usize == i)
        });
        let output = if sequential {
            let value = self.vector_i64(first.reg, plan.wide || lanes == 4);
            self.little_bitcast(vector, value)
        } else {
            let mut sources = [None; 2];
            let bytes = 1usize << size;
            let mut selectors = [0; 16];
            for (i, lane) in operands[..lanes].iter().copied().flatten().enumerate() {
                let source = sources
                    .iter()
                    .position(|s: &Option<Source>| s.is_none_or(|s| s.reg == lane.reg))
                    .expect("admitted FP operand uses at most two registers");
                let part = sources[source].get_or_insert(Source {
                    reg: lane.reg,
                    halves: 0,
                });
                part.halves |= 1 << (usize::from(lane.index) * bytes / 8);
                for byte in 0..bytes {
                    selectors[i * bytes + byte] =
                        (source * 16 + usize::from(lane.index) * bytes + byte) as u8;
                }
            }
            let mut values = [None; 2];
            for (i, source) in sources.into_iter().enumerate() {
                let Some(source) = source else { break };
                let (value, offset) = self.fp_lane_source(source);
                if offset != 0 {
                    for selector in &mut selectors[..lanes * bytes] {
                        if usize::from(*selector) / 16 == i {
                            *selector -= offset;
                        }
                    }
                }
                values[i] = Some(self.little_bitcast(I8X16, value));
            }
            let a = values[0].unwrap();
            let b = values[1].unwrap_or(a);
            let mask = self.b.func.dfg.immediates.push(selectors.as_slice().into());
            let bits = self.b.ins().shuffle(a, b, mask);
            let bits = self.little_bitcast(I64X2, bits);
            let bits = if lanes * bytes == 8 {
                clear_upper(self.b, bits)
            } else {
                bits
            };
            self.little_bitcast(vector, bits)
        };
        let mut value = output;
        if operands[..lanes].iter().any(|lane| lane.unwrap().negate) {
            let bytes = 1usize << size;
            let signed: [u8; 16] = std::array::from_fn(|i| {
                if (i + 1).is_multiple_of(bytes) && operands[i / bytes].is_some_and(|l| l.negate) {
                    0x80
                } else {
                    0
                }
            });
            let constant = self.b.func.dfg.constants.insert(signed.as_slice().into());
            let mask = self.b.ins().vconst(vector, constant);
            value = self.b.ins().bxor(value, mask);
        }
        // A .2S divisor must not execute inactive 0 / 0; the producer
        // has no other nonzero padding value.
        if !plan.wide && lanes == 2 && pad != 0 {
            debug_assert_eq!(ty, I32);
            let high = self.iconst(pad | (pad << 32));
            let bits = self.little_bitcast(I64X2, value);
            let bits = self.b.ins().insertlane(bits, high, 1);
            value = self.little_bitcast(vector, bits);
        }
        value
    }

    fn fp_lane_source(&mut self, source: Source) -> (Value, u8) {
        if self.registers.is_packed(source.reg) || source.halves == 3 {
            return (self.vector_i64(source.reg, true), 0);
        }
        let hi = source.halves == 2;
        let half = self.load_cpu(vector_offset(source.reg, hi));
        (
            self.b.ins().scalar_to_vector(I64X2, half),
            if hi { 8 } else { 0 },
        )
    }
}
