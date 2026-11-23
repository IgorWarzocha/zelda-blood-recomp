//! Packed integer execution on the same private SSA values as scalar code.
use super::{
    a64::vector_int::{Input, Op, PairOp, Plan},
    emit::Emitter,
    registers::{clear_upper, vector_offset},
};
use cpu::Lop;
use cranelift_codegen::ir::{InstBuilder, Type, Value, condcodes::IntCC, types::*};

impl Emitter<'_, '_> {
    pub(super) fn vector_table(
        &mut self,
        first: u8,
        count: u8,
        indices: u8,
        keep: Option<u8>,
        wide: bool,
    ) -> Value {
        let keys = self.vector_i64(indices, wide);
        let keys = self.little_bitcast(I8X16, keys);
        let read_row = |e: &mut Self, reg| {
            let row = e.vector_i64(reg, true);
            e.little_bitcast(I8X16, row)
        };
        let row = read_row(self, first);
        let mut output = self.b.ins().swizzle(row, keys);
        for i in 1..count {
            let row = read_row(self, (first + i) & 31);
            let offset = self.integer_constant(I8X16, 16 * i64::from(i));
            // Wrapped indices below this row start are >= 208; swizzle
            // zeros all indices >= 16, so at most one row supplies each byte.
            let keys = self.b.ins().isub(keys, offset);
            let bytes = self.b.ins().swizzle(row, keys);
            output = self.b.ins().bor(output, bytes);
        }
        if let Some(old) = keep {
            let old = self.vector_i64(old, wide);
            let old = self.little_bitcast(I8X16, old);
            let end = self.integer_constant(I8X16, 16 * i64::from(count));
            let miss = self
                .b
                .ins()
                .icmp(IntCC::UnsignedGreaterThanOrEqual, keys, end);
            output = self.integer_bit_select(miss, old, output);
        }
        self.pack_integer(output, 0, if wide { 16 } else { 8 })
    }

    pub(super) fn integer_vector(&mut self, plan: &Plan) -> Value {
        let packed = plan.count > 1;
        let ty = lane_type(plan.size, packed);
        // A narrowing instruction computes in the source width. Widening
        // instead extends each operand independently before ALU/accumulation.
        let a = self.integer_input(plan.left, plan.count);
        let b = plan
            .right
            .map(|input| self.integer_input(input, plan.count));
        let acc = plan.acc.map(|input| self.integer_input(input, plan.count));
        let result = match plan.op {
            Op::Add => self.b.ins().iadd(a, b.unwrap()),
            Op::Sub => self.b.ins().isub(a, b.unwrap()),
            Op::Mul => self.b.ins().imul(a, b.unwrap()),
            Op::Saturate { sub, unsigned } => {
                self.saturating_lanes(ty, a, b.unwrap(), sub, unsigned)
            }
            Op::NarrowSat {
                in_unsigned,
                out_unsigned,
            } => self.saturating_narrow(a, plan.size, in_unsigned, out_unsigned),
            Op::ShiftSat {
                amount,
                in_unsigned,
                out_unsigned,
            } => self.saturating_shift(a, amount, in_unsigned, out_unsigned),
            Op::ShiftNarrowSat {
                amount,
                round,
                in_unsigned,
                out_unsigned,
            } => {
                // Rounding and saturation must see the whole source,
                // unlike the wrapping RSHRN bias.
                let shifted = self.shift_right(a, amount, in_unsigned, round);
                self.saturating_narrow(shifted, plan.size, in_unsigned, out_unsigned)
            }
            Op::SaturateUnary { absolute } => {
                let zero = self.integer_constant(ty, 0);
                let neg = self.saturating_lanes(ty, zero, a, true, false);
                if absolute {
                    self.b.ins().smax(a, neg)
                } else {
                    neg
                }
            }
            Op::HalfSub { unsigned } => self.half_subtract(a, b.unwrap(), unsigned),
            Op::WidenPair { unsigned } => {
                let bits = if packed {
                    a
                } else {
                    self.b.ins().scalar_to_vector(I64X2, a)
                };
                let x = self.little_bitcast(lane_type(plan.size - 1, true), bits);
                let sum = self.widen_pairs(x, plan.size - 1, unsigned);
                if let Some(acc) = acc {
                    let acc = if packed {
                        acc
                    } else {
                        self.b.ins().scalar_to_vector(I64X2, acc)
                    };
                    self.b.ins().iadd(sum, acc)
                } else {
                    sum
                }
            }
            Op::Reduce { op, unsigned } => {
                return self.reduce_lanes(a, plan.size, plan.count, op, unsigned);
            }
            Op::AccMul { sub } => self.mul_acc(a, b.unwrap(), acc.unwrap(), sub),
            Op::Compare(cc) => {
                let b = b.unwrap_or_else(|| self.integer_constant(ty, 0));
                self.lane_mask(cc, a, b)
            }
            Op::TestBits => {
                let bits = self.b.ins().band(a, b.unwrap());
                let zero = self.integer_constant(ty, 0);
                self.lane_mask(IntCC::NotEqual, bits, zero)
            }
            Op::MinMax { max, unsigned } => self.minmax(a, b.unwrap(), max, unsigned),
            Op::Pair { op: PairOp::Add }
                if matches!(ty, I16X8 | I32X4) && (u16::from(plan.count) << plan.size) == 16 =>
            {
                self.b.ins().iadd_pairwise(a, b.unwrap())
            }
            Op::Pair { op } => {
                let (x, y) = self.pair_lanes(a, b.unwrap(), plan.size, plan.count);
                match op {
                    PairOp::Add => self.b.ins().iadd(x, y),
                    PairOp::MinMax { max, unsigned } => self.minmax(x, y, max, unsigned),
                }
            }
            Op::Logic(op) => self.vector_logic(op, a, b.unwrap(), acc),
            Op::Abs => {
                let minus = self.b.ins().ineg(a);
                self.b.ins().smax(a, minus)
            }
            Op::Neg => self.b.ins().ineg(a),
            Op::Not => self.b.ins().bnot(a),
            Op::FpSign { negate } => {
                let sign = self.integer_constant(ty, 1i64 << (ty.lane_bits() - 1));
                if negate {
                    self.b.ins().bxor(a, sign)
                } else {
                    self.b.ins().band_not(a, sign)
                }
            }
            Op::FpMask {
                relation,
                absolute,
                swap,
            } => {
                let b = b.unwrap_or_else(|| self.integer_constant(ty, 0));
                let (a, b) = if swap { (b, a) } else { (a, b) };
                self.fp_ordered_mask(ty, a, b, relation, absolute)
            }
            Op::Left(amount) => self.b.ins().ishl_imm_u(a, i64::from(amount)),
            Op::Right {
                amount,
                unsigned,
                round,
                add,
            } => {
                let shifted = self.shift_right(a, amount, unsigned, round);
                if add {
                    self.b.ins().iadd(acc.unwrap(), shifted)
                } else {
                    shifted
                }
            }
            Op::WidenLeft { amount, unsigned } => {
                let x = self.extend_lanes(a, ty, unsigned);
                self.b.ins().ishl_imm_u(x, i64::from(amount))
            }
            Op::NarrowRight { amount, round } => self.narrow_shift(a, amount, round),
            Op::NarrowHigh { sub, round } => {
                let b = b.unwrap();
                let x = if sub {
                    self.b.ins().isub(a, b)
                } else {
                    self.b.ins().iadd(a, b)
                };
                // High-half arithmetic wraps in the input width, *including*
                // the rounding bias, before selecting the upper bits.
                let half = 8 << plan.size;
                let x = if round {
                    let bias =
                        self.integer_constant(self.b.func.dfg.value_type(x), 1i64 << (half - 1));
                    self.b.ins().iadd(x, bias)
                } else {
                    x
                };
                self.shift_right(x, half, true, false)
            }
            Op::ShiftInsert { amount, left } => self.shift_insert(a, acc.unwrap(), amount, left),
            Op::VariableShift { unsigned, round } => {
                self.variable_shift(a, b.unwrap(), plan.count, unsigned, round)
            }
            Op::Widen { op, unsigned } => {
                let a = self.extend_lanes(a, ty, unsigned);
                let b = self.extend_lanes(b.unwrap(), ty, unsigned);
                match op {
                    Lop::Addl | Lop::Addw => self.b.ins().iadd(a, b),
                    Lop::Subl | Lop::Subw => self.b.ins().isub(a, b),
                    Lop::Mull => self.b.ins().imul(a, b),
                    Lop::Mlal | Lop::Mlsl => self.mul_acc(a, b, acc.unwrap(), op == Lop::Mlsl),
                    Lop::Abdl | Lop::Abal => self.absdiff(a, b, unsigned, acc),
                    _ => unreachable!("admitted widening operation"),
                }
            }
            Op::AbsDiff { unsigned, .. } => self.absdiff(a, b.unwrap(), unsigned, acc),
            Op::HalfAdd { unsigned, round } => {
                let b = b.unwrap();
                if unsigned && round && matches!(ty, I8X16 | I16X8) {
                    let average = self.b.ins().avg_round(a, b);
                    return self.pack_integer(average, plan.size, plan.count);
                }
                let differing = self.b.ins().bxor(a, b);
                let common = self.b.ins().band(a, b);
                let half = self.shift_right(differing, 1, unsigned, round);
                self.b.ins().iadd(common, half)
            }
        };
        self.pack_integer(result, plan.size, plan.count)
    }

    fn integer_input(&mut self, input: Input, count: u8) -> Value {
        let (start, end) = input.span(count);
        if count == 1 || input.splat {
            let half = self.load_cpu(vector_offset(input.reg, start >= 64));
            let offset = start % 64;
            let bits = if offset == 0 {
                half
            } else {
                self.b.ins().ushr_imm_u(half, i64::from(offset))
            };
            let ty = lane_type(input.size, false);
            let scalar = if ty == I64 {
                bits
            } else {
                self.b.ins().ireduce(ty, bits)
            };
            return if count > 1 {
                self.b.ins().splat(lane_type(input.size, true), scalar)
            } else {
                scalar
            };
        }
        let source = match (start, end) {
            (0, _) => self.vector_i64(input.reg, end > 64),
            (64, _) => {
                let high = self.load_cpu(vector_offset(input.reg, true));
                self.b.ins().scalar_to_vector(I64X2, high)
            }
            _ => unreachable!("packed lane spans start at a register half"),
        };
        self.little_bitcast(lane_type(input.size, true), source)
    }

    fn extend_lanes(&mut self, x: Value, to: Type, unsigned: bool) -> Value {
        let from = self.b.func.dfg.value_type(x);
        if from == to {
            x
        } else if from.is_vector() {
            if unsigned {
                self.b.ins().uwiden_low(x)
            } else {
                self.b.ins().swiden_low(x)
            }
        } else if unsigned {
            self.b.ins().uextend(to, x)
        } else {
            self.b.ins().sextend(to, x)
        }
    }

    pub(super) fn pack_integer(&mut self, x: Value, size: u8, count: u8) -> Value {
        let scalar = lane_type(size, false);
        let ty = self.b.func.dfg.value_type(x);
        if !ty.is_vector() {
            let lo = if scalar != ty {
                self.b.ins().ireduce(scalar, x)
            } else {
                x
            };
            let lo = if scalar != I64 {
                self.b.ins().uextend(I64, lo)
            } else {
                lo
            };
            return self.b.ins().scalar_to_vector(I64X2, lo);
        }
        let packed = if ty.lane_type() != scalar {
            // XTN/SHRN discard high bits; x86 signed/unsigned saturating packs
            // do not implement this operation. Select only the low bytes.
            let bytes = 1usize << size;
            let mask = std::array::from_fn(|i| {
                if i < usize::from(count) * bytes {
                    (i / bytes * 2 * bytes + i % bytes) as u8
                } else {
                    0 // the upper 64 bits are not consumed
                }
            });
            self.lane_shuffle(x, x, mask, I64X2)
        } else {
            self.little_bitcast(I64X2, x)
        };
        if u16::from(count) * (8u16 << size) > 64 {
            packed
        } else {
            clear_upper(self.b, packed)
        }
    }

    fn pair_lanes(&mut self, a: Value, b: Value, size: u8, count: u8) -> (Value, Value) {
        let bytes = 1usize << size;
        let pairs = usize::from(count) / 2;
        let mask = |part| {
            std::array::from_fn(|i| {
                let lane = i / bytes;
                if lane >= 2 * pairs {
                    return 0; // inactive result lanes are not consumed
                }
                let v = if lane >= pairs { 16 } else { 0 };
                (v + ((lane % pairs) * 2 + part) * bytes + i % bytes) as u8
            })
        };
        let ty = lane_type(size, true);
        (
            self.lane_shuffle(a, b, mask(0), ty),
            self.lane_shuffle(a, b, mask(1), ty),
        )
    }

    pub(super) fn lane_shuffle(&mut self, a: Value, b: Value, mask: [u8; 16], ty: Type) -> Value {
        let a = self.little_bitcast(I8X16, a);
        let b = self.little_bitcast(I8X16, b);
        let mask = self.b.func.dfg.immediates.push(mask.as_slice().into());
        let x = self.b.ins().shuffle(a, b, mask);
        self.little_bitcast(ty, x)
    }

    pub(super) fn minmax(&mut self, a: Value, b: Value, max: bool, unsigned: bool) -> Value {
        match (max, unsigned) {
            (true, true) => self.b.ins().umax(a, b),
            (true, false) => self.b.ins().smax(a, b),
            (false, true) => self.b.ins().umin(a, b),
            (false, false) => self.b.ins().smin(a, b),
        }
    }

    pub(super) fn lane_mask(&mut self, cc: IntCC, a: Value, b: Value) -> Value {
        let mask = self.b.ins().icmp(cc, a, b);
        let ty = self.b.func.dfg.value_type(a);
        if ty.is_vector() {
            mask
        } else {
            let yes = self.integer_constant(ty, -1);
            let no = self.integer_constant(ty, 0);
            self.b.ins().select(mask, yes, no)
        }
    }

    fn absdiff(&mut self, a: Value, b: Value, unsigned: bool, acc: Option<Value>) -> Value {
        let lo = self.minmax(a, b, false, unsigned);
        let hi = self.minmax(a, b, true, unsigned);
        let diff = self.b.ins().isub(hi, lo);
        if let Some(acc) = acc {
            self.b.ins().iadd(acc, diff)
        } else {
            diff
        }
    }

    fn mul_acc(&mut self, a: Value, b: Value, acc: Value, sub: bool) -> Value {
        let product = self.b.ins().imul(a, b);
        if sub {
            self.b.ins().isub(acc, product)
        } else {
            self.b.ins().iadd(acc, product)
        }
    }

    fn vector_logic(&mut self, op: u8, a: Value, b: Value, old: Option<Value>) -> Value {
        match op {
            0 => self.b.ins().band(a, b),
            1 => self.b.ins().band_not(a, b),
            2 => self.b.ins().bor(a, b),
            3 => self.b.ins().bor_not(a, b),
            4 => self.b.ins().bxor(a, b),
            5 => self.integer_bit_select(old.unwrap(), a, b),
            6 => self.integer_bit_select(b, a, old.unwrap()),
            7 => self.integer_bit_select(b, old.unwrap(), a),
            _ => unreachable!("admitted SIMD logical operation"),
        }
    }

    fn integer_bit_select(&mut self, mask: Value, a: Value, b: Value) -> Value {
        let on = self.b.ins().band(mask, a);
        let off = self.b.ins().band_not(b, mask);
        self.b.ins().bor(on, off)
    }

    pub(super) fn integer_constant(&mut self, ty: Type, value: i64) -> Value {
        let scalar = self.b.ins().iconst(ty.lane_type(), value);
        if ty.is_vector() {
            self.b.ins().splat(ty, scalar)
        } else {
            scalar
        }
    }
}

pub(super) fn lane_type(size: u8, packed: bool) -> Type {
    [I8, I16, I32, I64, I8X16, I16X8, I32X4, I64X2][usize::from(size) + 4 * usize::from(packed)]
}
