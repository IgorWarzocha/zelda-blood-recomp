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
use crate::cpu_abi::Fop;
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
        let (i, fv, vector) = if plan.wide {
            (I64, if scalar { F64 } else { F64X2 }, F64X2)
        } else {
            (I32, if scalar { F32 } else { F32X4 }, F32X4)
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
        let mut args = Vec::new();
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
            args.push(self.fp_operand(operand, plan, i, pad));
        }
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
            Fop::Max | Fop::Maxnm => self.b.ins().fmax(a, b),
            Fop::Min | Fop::Minnm => self.b.ins().fmin(a, b),
        };

        // The bridge masks host exceptions and installs nearest + guest FZ
        // (FTZ/DAZ). Guest FPSR is separate. As in cpu::fp_arith, only the
        // accepted result is observable; redo exceptions from the original bits.
        let bad = self.fp_reject(op, v, &args);
        let mode = self.b.ins().band_imm_u(fpcr, crate::cpu_abi::FPCR_RM as i64);
        let reject = if scalar {
            let directed = self.b.ins().icmp_imm_u(IntCC::NotEqual, mode, 0);
            self.b.ins().bor(directed, bad)
        } else {
            // Keep the entire rejection test in SIMD through the branch.
            let mode = self.b.ins().scalar_to_vector(I64X2, mode);
            let bad = self.little_bitcast(I64X2, bad);
            let any = self.b.ins().bor(mode, bad);
            self.b.ins().vany_true(any)
        };
        let slow = self.b.create_block();
        let join = self.b.create_block();
        let result = self.b.append_block_param(join, I64X2);
        self.b.set_cold_block(slow);
        let vector = if scalar {
            self.b.ins().scalar_to_vector(vector, v)
        } else {
            v
        };
        let bits = self.little_bitcast(I64X2, vector);
        let packed = if !plan.wide && plan.lanes == 2 {
            clear_upper(self.b, bits)
        } else {
            bits
        };
        self.b.ins().brif(reject, slow, &[], join, &[packed.into()]);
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

    fn fp_reject(&mut self, op: Fop, v: Value, args: &[Value]) -> Value {
        let ty = self.b.func.dfg.value_type(v);
        let min = if ty.lane_type() == F64 {
            f64::MIN_POSITIVE
        } else {
            f64::from(f32::MIN_POSITIVE)
        };
        match op {
            Fop::Mul | Fop::Mulx | Fop::Nmul | Fop::Madd | Fop::Div | Fop::Rsqrts => {
                // ARM flushes before rounding. A tiny result can round up to
                // min_normal on x86, so leave that boundary to the helper.
                let magnitude = self.b.ins().fabs(v);
                let boundary = self.fp_constant(ty, min);
                if !ty.is_vector() && op != Fop::Rsqrts {
                    return self
                        .b
                        .ins()
                        .fcmp(FloatCC::UnorderedOrEqual, magnitude, boundary);
                }
                // x64 CLIF has no vector unordered-or-equal predicate.
                let tiny = self.b.ins().fcmp(FloatCC::Equal, magnitude, boundary);
                let bad = if op == Fop::Rsqrts {
                    // The unscaled FMA can overflow before the final halving.
                    // The exact path can instead halve one input first.
                    let inf = self.fp_constant(ty, f64::INFINITY);
                    self.b
                        .ins()
                        .fcmp(FloatCC::UnorderedOrGreaterThanOrEqual, magnitude, inf)
                } else {
                    self.b.ins().fcmp(FloatCC::Unordered, v, v)
                };
                self.b.ins().bor(tiny, bad)
            }
            Fop::Max | Fop::Maxnm | Fop::Min | Fop::Minnm => {
                // CLIF min/max propagate NaN and handle signed zero. Keep
                // subnormal inputs in the helper: a tie can use raw bits
                // that DAZ interpreted as zero but did not overwrite.
                let mut bad = self.b.ins().fcmp(FloatCC::Unordered, v, v);
                let iv = self.b.func.dfg.value_type(args[0]);
                let limit = if iv.lane_type() == I64 {
                    1 << 52
                } else {
                    1 << 23
                };
                let limit = self.fp_mask(iv, limit - 1);
                let mask = self.fp_mask(iv, !(1i64 << (iv.lane_bits() - 1)));
                let one = self.fp_mask(iv, 1);
                for &arg in args {
                    let mag = self.b.ins().band(arg, mask);
                    let below = self.b.ins().isub(mag, one);
                    let denormal = self.b.ins().icmp(IntCC::UnsignedLessThan, below, limit);
                    bad = self.b.ins().bor(bad, denormal);
                }
                bad
            }
            _ => self.b.ins().fcmp(FloatCC::Unordered, v, v),
        }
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
