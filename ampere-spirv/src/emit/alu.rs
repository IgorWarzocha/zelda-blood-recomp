//! Scalar arithmetic, comparisons and bitwise arithmetic lowering.
use super::*;
use rspirv2::core::operands::GroupOperation;
use rspirv2::operand::{IdRef, IdScope};
mod directed_mul;
mod fma_rtz;
mod logic;

const GLSL_FIND_S_MSB: u32 = 74;
const GLSL_FIND_U_MSB: u32 = 75;

pub(super) fn scale_bits(scale: u32) -> u32 {
    match scale {
        1 => 0x3e00_0000,
        2 => 0x3e80_0000,
        3 => 0x3f00_0000,
        5 => 0x4000_0000,
        6 => 0x4080_0000,
        7 => 0x4100_0000,
        _ => 0x3f80_0000,
    }
}

impl Gen {
    fn bit_count_source(&mut self, operand: Operand, invert: bool) -> Result<u32, Error> {
        let value = self.operand(operand, false)?;
        Ok(if invert {
            spv_unary!(self.module, OpNot, self.uint_ty, value)
        } else {
            value
        })
    }

    pub(super) fn alu(
        &mut self,
        op: Alu,
        a: Operand,
        b: Operand,
        c: Operand,
        scale: u32,
        sat: bool,
    ) -> Result<u32, Error> {
        let value = match op {
            Alu::FMulDirected { round, flush } => self.directed_fmul(a, b, round, flush, sat)?,
            Alu::FFmaRtz => self.fma_rtz(a, b, c)?,
            Alu::FMul
            | Alu::FMulDnz { .. }
            | Alu::FAdd
            | Alu::FFma
            | Alu::FFmaDnz { .. }
            | Alu::FMin
            | Alu::FMax => {
                let mut left = self.foperand(a)?;
                let mut right = self.foperand(b)?;
                let mut third = if matches!(op, Alu::FFma | Alu::FFmaDnz { .. }) {
                    self.foperand(c)?
                } else {
                    0
                };
                let explicit_flush = matches!(
                    op,
                    Alu::FMulDnz { flush: true } | Alu::FFmaDnz { flush: true }
                ) && !self.uses_declared_flush();
                if explicit_flush {
                    left = self.flush_f32(left);
                    right = self.flush_f32(right);
                    if matches!(op, Alu::FFmaDnz { .. }) {
                        third = self.flush_f32(third);
                    }
                }
                let mut value = match op {
                    Alu::FAdd => spv_binary!(self.module, OpFAdd, self.float_ty, left, right),
                    Alu::FFma => {
                        self.module
                            .ext(self.float_ty, self.glsl, 50, &[left, right, third])
                    }
                    Alu::FFmaDnz { .. } => self.dnz_fma(left, right, third),
                    Alu::FMin => self
                        .module
                        .ext(self.float_ty, self.glsl, 37, &[left, right]),
                    Alu::FMax => self
                        .module
                        .ext(self.float_ty, self.glsl, 40, &[left, right]),
                    Alu::FMulDnz { .. } => {
                        let product = self.module.fmul(self.float_ty, left, right);
                        self.dnz_product(left, right, product)
                    }
                    _ => self.module.fmul(self.float_ty, left, right),
                };
                if !matches!(scale, 0 | 4) {
                    let factor = self.fconst(scale_bits(scale));
                    value = self.module.fmul(self.float_ty, value, factor);
                }
                if explicit_flush {
                    value = self.flush_f32(value);
                }
                if sat {
                    let zero = self.fconst(0);
                    let one = self.fconst(0x3f80_0000);
                    // Scalar .SAT maps NaN to +0; FClamp leaves NaN unspecified.
                    value = self
                        .module
                        .ext(self.float_ty, self.glsl, 80, &[value, zero]);
                    value = self.module.ext(self.float_ty, self.glsl, 79, &[value, one]);
                }
                self.bitcast(self.uint_ty, value)
            }
            Alu::IAdd => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                spv_binary!(self.module, OpIAdd, self.uint_ty, left, right)
            }
            Alu::IMulAdd => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                let add = self.operand(c, false)?;
                let product = spv_binary!(self.module, OpIMul, self.uint_ty, left, right);
                spv_binary!(self.module, OpIAdd, self.uint_ty, product, add)
            }
            Alu::Shl => self.shift(true, a, b)?,
            Alu::Shr => self.shift(false, a, b)?,
            Alu::Sar => {
                let raw = self.operand(a, false)?;
                let left = self.bitcast(self.int_ty, raw);
                let amount = self.operand(b, false)?;
                let shifted = spv_shift!(
                    self.module,
                    OpShiftRightArithmetic,
                    self.int_ty,
                    left,
                    amount
                );
                self.bitcast(self.uint_ty, shifted)
            }
            Alu::Lop3 { lut } => self.lop3(a, b, c, lut)?,
            Alu::F2I(conversion) => self.float_to_int(a, conversion)?,
            Alu::I2F(conversion) => self.int_to_float(a, conversion)?,
            Alu::IMnmx { signed, select } => self.imnmx(a, b, signed, select)?,
            Alu::Mufu { op } => self.mufu(op, a)?,
            Alu::Popc { invert } => {
                let value = self.bit_count_source(a, invert)?;
                spv_result!(self.module, OpBitCount, self.uint_ty, base: IdRef::from(value))
            }
            Alu::Flo {
                signed,
                distance,
                invert,
            } => {
                let value = self.bit_count_source(a, invert)?;
                let (ty, input, scan) = if signed {
                    (
                        self.int_ty,
                        self.bitcast(self.int_ty, value),
                        GLSL_FIND_S_MSB,
                    )
                } else {
                    (self.uint_ty, value, GLSL_FIND_U_MSB)
                };
                let msb = self.module.ext(ty, self.glsl, scan, &[input]);
                let msb = if signed {
                    self.bitcast(self.uint_ty, msb)
                } else {
                    msb
                };
                if distance {
                    let none = self.uconst(u32::MAX);
                    let absent = spv_binary!(self.module, OpIEqual, self.bool_ty, msb, none);
                    let top = self.uconst(31);
                    let clz = spv_binary!(self.module, OpISub, self.uint_ty, top, msb);
                    self.module.select(self.uint_ty, absent, none, clz)
                } else {
                    msb
                }
            }
            Alu::BitRev => {
                let value = self.operand(a, false)?;
                spv_result!(self.module, OpBitReverse, self.uint_ty, base: IdRef::from(value))
            }
            Alu::PackF16 { merge } => self.pack_f16(a, b, merge)?,
            Alu::F2ip { rounding } => self.f2ip(a, b, rounding)?,
            Alu::Redux => {
                let value = self.operand(a, false)?;
                let scope = self.uconst(3);
                match scale {
                    0x10000 => {
                        spv_result!(self.module, OpGroupNonUniformUMin, self.uint_ty, execution: IdScope::from(scope), operation: GroupOperation::Reduce, value: IdRef::from(value), cluster_size: None)
                    }
                    0x14000 => {
                        spv_result!(self.module, OpGroupNonUniformSMax, self.uint_ty, execution: IdScope::from(scope), operation: GroupOperation::Reduce, value: IdRef::from(value), cluster_size: None)
                    }
                    0x4000 => {
                        spv_result!(self.module, OpGroupNonUniformFMax, self.uint_ty, execution: IdScope::from(scope), operation: GroupOperation::Reduce, value: IdRef::from(value), cluster_size: None)
                    }
                    0x8000 => {
                        spv_result!(self.module, OpGroupNonUniformBitwiseAnd, self.uint_ty, execution: IdScope::from(scope), operation: GroupOperation::Reduce, value: IdRef::from(value), cluster_size: None)
                    }
                    _ => {
                        spv_result!(self.module, OpGroupNonUniformIAdd, self.uint_ty, execution: IdScope::from(scope), operation: GroupOperation::Reduce, value: IdRef::from(value), cluster_size: None)
                    }
                }
            }
            Alu::FloatSet {
                cmp,
                combine,
                input,
                flush,
            } => self.float_set(cmp, a, b, combine, input, flush)?,
            Alu::Frnd { mode } => {
                let value = self.foperand(a)?;
                let op = match mode {
                    0 => 2,
                    1 => 8,
                    2 => 9,
                    _ => 3,
                };
                let rounded = self.module.ext(self.float_ty, self.glsl, op, &[value]);
                self.bitcast(self.uint_ty, rounded)
            }
            Alu::Extend { signed } => {
                let value = self.operand(a, false)?;
                let width = self.operand(b, false)?;
                if signed {
                    let value = self.bitcast(self.int_ty, value);
                    let value = spv_result!(self.module, OpBitFieldSExtract, self.int_ty, base: IdRef::from(value), offset: IdRef::from(self.zero), count: IdRef::from(width));
                    self.bitcast(self.uint_ty, value)
                } else {
                    spv_result!(self.module, OpBitFieldUExtract, self.uint_ty, base: IdRef::from(value), offset: IdRef::from(self.zero), count: IdRef::from(width))
                }
            }
            Alu::IAbs => {
                let value = self.operand(a, false)?;
                let signed = self.bitcast(self.int_ty, value);
                let neg = spv_unary!(self.module, OpSNegate, self.int_ty, signed);
                let negative = self.bitcast(self.uint_ty, neg);
                let zero = self.bitcast(self.int_ty, self.zero);
                let flag = spv_binary!(self.module, OpSLessThan, self.bool_ty, signed, zero);
                self.module.select(self.uint_ty, flag, negative, value)
            }
            Alu::LeaHi => {
                let value = self.operand(a, false)?;
                let amount = self.operand(b, false)?;
                let addend = self.operand(c, false)?;
                let shifted = spv_shift!(
                    self.module,
                    OpShiftRightLogical,
                    self.uint_ty,
                    value,
                    amount
                );
                spv_binary!(self.module, OpIAdd, self.uint_ty, shifted, addend)
            }
            Alu::MulHi => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                let pair = spv_binary!(self.module, OpUMulExtended, self.pair_ty, left, right);
                self.module.extract(self.uint_ty, pair, 1)
            }
        };
        Ok(value)
    }

    /// Mesa's fmulz shape. FTZ operands are flushed by the caller or module mode.
    fn dnz_product(&mut self, a: u32, b: u32, product: u32) -> u32 {
        let a = self.module.ext(self.float_ty, self.glsl, 4, &[a]);
        let b = self.module.ext(self.float_ty, self.glsl, 4, &[b]);
        let smaller = self.module.ext(self.float_ty, self.glsl, 79, &[a, b]);
        let zero = self.fconst(0);
        let is_zero = spv_binary!(self.module, OpFOrdEqual, self.bool_ty, smaller, zero);
        self.module.select(self.float_ty, is_zero, zero, product)
    }

    /// FFMA.DNZ. The fast shape is `Fma(b == 0 ? 0 : a, a == 0 ? 0 : b, c + 0)`.
    /// `c + 0` turns a -0 addend into +0, so a zero factor yields +0 + c.
    fn dnz_fma(&mut self, a: u32, b: u32, c: u32) -> u32 {
        let zero = self.fconst(0);
        let addend = spv_binary!(self.module, OpFAdd, self.float_ty, c, zero);
        let a_zero = spv_binary!(self.module, OpFOrdEqual, self.bool_ty, a, zero);
        let b_zero = spv_binary!(self.module, OpFOrdEqual, self.bool_ty, b, zero);
        let factor_a = self.module.select(self.float_ty, b_zero, zero, a);
        let factor_b = self.module.select(self.float_ty, a_zero, zero, b);
        self.module
            .ext(self.float_ty, self.glsl, 50, &[factor_a, factor_b, addend])
    }

    /// Integer classification also works when host float comparisons flush inputs.
    /// Keep the sign of zero and leave normal numbers, infinities and NaNs intact.
    pub(in crate::emit) fn flush_f32(&mut self, value: u32) -> u32 {
        if let Some(bits) = self.module.word_literal(self.float_ty, value) {
            return if bits & 0x7f80_0000 == 0 {
                self.fconst(bits & 0x8000_0000)
            } else {
                value
            };
        }
        let bits = self.bitcast(self.uint_ty, value);
        let flushed = self.native_flush_float(bits);
        self.bitcast(self.float_ty, flushed)
    }

    pub(super) fn compare(
        &mut self,
        floating: bool,
        signed: bool,
        cmp: Cmp,
        a: Operand,
        b: Operand,
    ) -> Result<u32, Error> {
        if let Cmp::Float { code, flush } = cmp {
            if code == 0 {
                return Ok(self.false_id);
            }
            if code == 15 {
                return Ok(self.true_id);
            }
            let mut left = self.foperand(a)?;
            let mut right = self.foperand(b)?;
            if flush && !self.uses_declared_flush() {
                left = self.flush_f32(left);
                right = self.flush_f32(right);
            }
            return Ok(self.float_comparison_values(u32::from(code), left, right));
        }
        if matches!(cmp, Cmp::False) {
            return Ok(self.false_id);
        }
        if matches!(cmp, Cmp::True) {
            return Ok(self.true_id);
        }
        if floating {
            let left = self.foperand(a)?;
            let right = self.foperand(b)?;
            return Ok(match cmp {
                Cmp::Lt => spv_binary!(self.module, OpFOrdLessThan, self.bool_ty, left, right),
                Cmp::Eq => spv_binary!(self.module, OpFOrdEqual, self.bool_ty, left, right),
                Cmp::Le => spv_binary!(self.module, OpFOrdLessThanEqual, self.bool_ty, left, right),
                Cmp::Gt => spv_binary!(self.module, OpFOrdGreaterThan, self.bool_ty, left, right),
                Cmp::Ne => spv_binary!(self.module, OpFOrdNotEqual, self.bool_ty, left, right),
                Cmp::Ge => spv_binary!(
                    self.module,
                    OpFOrdGreaterThanEqual,
                    self.bool_ty,
                    left,
                    right
                ),
                _ => spv_binary!(self.module, OpFOrdEqual, self.bool_ty, left, right),
            });
        }
        let left = self.operand(a, false)?;
        let right = self.operand(b, false)?;
        let left = if signed {
            self.bitcast(self.int_ty, left)
        } else {
            left
        };
        let right = if signed {
            self.bitcast(self.int_ty, right)
        } else {
            right
        };
        Ok(if signed {
            match cmp {
                Cmp::Lt => spv_binary!(self.module, OpSLessThan, self.bool_ty, left, right),
                Cmp::Eq => spv_binary!(self.module, OpIEqual, self.bool_ty, left, right),
                Cmp::Le => spv_binary!(self.module, OpSLessThanEqual, self.bool_ty, left, right),
                Cmp::Gt => spv_binary!(self.module, OpSGreaterThan, self.bool_ty, left, right),
                Cmp::Ne => spv_binary!(self.module, OpINotEqual, self.bool_ty, left, right),
                Cmp::Ge => spv_binary!(self.module, OpSGreaterThanEqual, self.bool_ty, left, right),
                _ => spv_binary!(self.module, OpIEqual, self.bool_ty, left, right),
            }
        } else {
            match cmp {
                Cmp::Lt => spv_binary!(self.module, OpULessThan, self.bool_ty, left, right),
                Cmp::Eq => spv_binary!(self.module, OpIEqual, self.bool_ty, left, right),
                Cmp::Le => spv_binary!(self.module, OpULessThanEqual, self.bool_ty, left, right),
                Cmp::Gt => spv_binary!(self.module, OpUGreaterThan, self.bool_ty, left, right),
                Cmp::Ne => spv_binary!(self.module, OpINotEqual, self.bool_ty, left, right),
                Cmp::Ge => spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, left, right),
                _ => spv_binary!(self.module, OpIEqual, self.bool_ty, left, right),
            }
        })
    }

    pub(super) fn compare_ex(
        &mut self,
        signed: bool,
        cmp: Cmp,
        a: Operand,
        b: Operand,
        low: u32,
    ) -> Result<u32, Error> {
        if matches!(cmp, Cmp::False) {
            return Ok(self.false_id);
        }
        if matches!(cmp, Cmp::True) {
            return Ok(self.true_id);
        }
        let left = self.operand(a, false)?;
        let right = self.operand(b, false)?;
        let left = if signed {
            self.bitcast(self.int_ty, left)
        } else {
            left
        };
        let right = if signed {
            self.bitcast(self.int_ty, right)
        } else {
            right
        };
        Ok(match cmp {
            Cmp::Eq => {
                let eq = spv_binary!(self.module, OpIEqual, self.bool_ty, left, right);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, eq, low)
            }
            Cmp::Ne => {
                let ne = spv_binary!(self.module, OpINotEqual, self.bool_ty, left, right);
                spv_binary!(self.module, OpLogicalOr, self.bool_ty, ne, low)
            }
            Cmp::Lt | Cmp::Le => {
                let eq = spv_binary!(self.module, OpIEqual, self.bool_ty, left, right);
                let lt = if signed {
                    spv_binary!(self.module, OpSLessThan, self.bool_ty, left, right)
                } else {
                    spv_binary!(self.module, OpULessThan, self.bool_ty, left, right)
                };
                let tie = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, eq, low);
                spv_binary!(self.module, OpLogicalOr, self.bool_ty, lt, tie)
            }
            Cmp::Gt | Cmp::Ge => {
                let eq = spv_binary!(self.module, OpIEqual, self.bool_ty, left, right);
                let gt = if signed {
                    spv_binary!(self.module, OpSGreaterThan, self.bool_ty, left, right)
                } else {
                    spv_binary!(self.module, OpUGreaterThan, self.bool_ty, left, right)
                };
                let tie = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, eq, low);
                spv_binary!(self.module, OpLogicalOr, self.bool_ty, gt, tie)
            }
            _ => {
                let eq = spv_binary!(self.module, OpIEqual, self.bool_ty, left, right);
                spv_binary!(self.module, OpLogicalAnd, self.bool_ty, eq, low)
            }
        })
    }

    pub(super) fn shift(&mut self, left_shift: bool, a: Operand, b: Operand) -> Result<u32, Error> {
        let left = self.operand(a, false)?;
        let amount = self.operand(b, false)?;
        Ok(if left_shift {
            spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, left, amount)
        } else {
            spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, left, amount)
        })
    }

    pub(super) fn lop3(
        &mut self,
        a: Operand,
        b: Operand,
        c: Operand,
        lut: u8,
    ) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let c = self.operand(c, false)?;
        Ok(self.logic3([a, b, c], lut, false))
    }

    pub(super) fn imnmx(
        &mut self,
        a: Operand,
        b: Operand,
        signed: bool,
        select: Guard,
    ) -> Result<u32, Error> {
        let left = self.operand(a, false)?;
        let right = self.operand(b, false)?;
        let l = if signed {
            self.bitcast(self.int_ty, left)
        } else {
            left
        };
        let r = if signed {
            self.bitcast(self.int_ty, right)
        } else {
            right
        };
        let less = if signed {
            spv_binary!(self.module, OpSLessThan, self.bool_ty, l, r)
        } else {
            spv_binary!(self.module, OpULessThan, self.bool_ty, l, r)
        };
        let minimum = self.guard(select);
        let take_left = spv_binary!(self.module, OpLogicalEqual, self.bool_ty, less, minimum);
        Ok(self.module.select(self.uint_ty, take_left, left, right))
    }

    pub(super) fn mufu(&mut self, op: u8, a: Operand) -> Result<u32, Error> {
        let mut value = self.foperand(a)?;
        if op <= 1 {
            let tau = self.fconst(0x40c9_0fdb);
            value = self.module.fmul(self.float_ty, value, tau);
        }
        value = match op {
            0 => self.module.ext(self.float_ty, self.glsl, 14, &[value]),
            1 => self.module.ext(self.float_ty, self.glsl, 13, &[value]),
            2 => self.module.ext(self.float_ty, self.glsl, 29, &[value]),
            3 => self.module.ext(self.float_ty, self.glsl, 30, &[value]),
            4 => {
                let one = self.fconst(0x3f80_0000);
                spv_binary!(self.module, OpFDiv, self.float_ty, one, value)
            }
            5 => self.module.ext(self.float_ty, self.glsl, 32, &[value]),
            8 => self.module.ext(self.float_ty, self.glsl, 31, &[value]),
            9 => self.module.ext(self.float_ty, self.glsl, 21, &[value]),
            _ => {
                return Err(Error::Mode {
                    index: 0,
                    opcode: 0,
                });
            }
        };
        Ok(self.bitcast(self.uint_ty, value))
    }
}
