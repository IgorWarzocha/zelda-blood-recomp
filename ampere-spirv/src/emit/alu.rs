//! Scalar arithmetic, comparisons and bitwise arithmetic lowering.
use super::*;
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
            self.module.with_id(200, self.uint_ty, &[value])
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
                let left_bits = self.operand(a, true)?;
                let right_bits = self.operand(b, true)?;
                let third_bits = self.operand(c, true)?;
                let mut left = self.bitcast(self.float_ty, left_bits);
                let mut right = self.bitcast(self.float_ty, right_bits);
                let mut third = self.bitcast(self.float_ty, third_bits);
                let explicit_flush = matches!(
                    op,
                    Alu::FMulDnz { flush: true } | Alu::FFmaDnz { flush: true }
                ) && !self.dnz_uses_declared_flush();
                if explicit_flush {
                    left = self.flush_f32(left);
                    right = self.flush_f32(right);
                    if matches!(op, Alu::FFmaDnz { .. }) {
                        third = self.flush_f32(third);
                    }
                }
                let mut value = match op {
                    Alu::FAdd => self.module.with_id(129, self.float_ty, &[left, right]),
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
                self.module.with_id(128, self.uint_ty, &[left, right])
            }
            Alu::IMulAdd => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                let add = self.operand(c, false)?;
                let product = self.module.with_id(132, self.uint_ty, &[left, right]);
                self.module.with_id(128, self.uint_ty, &[product, add])
            }
            Alu::Shl => self.shift(196, a, b)?,
            Alu::Shr => self.shift(194, a, b)?,
            Alu::Sar => {
                let raw = self.operand(a, false)?;
                let left = self.bitcast(self.int_ty, raw);
                let amount = self.operand(b, false)?;
                let shifted = self.module.with_id(195, self.int_ty, &[left, amount]);
                self.bitcast(self.uint_ty, shifted)
            }
            Alu::Lop3 { lut } => self.lop3(a, b, c, lut)?,
            Alu::F2I(conversion) => self.float_to_int(a, conversion)?,
            Alu::I2F(conversion) => self.int_to_float(a, conversion)?,
            Alu::IMnmx { signed, select } => self.imnmx(a, b, signed, select)?,
            Alu::Mufu { op } => self.mufu(op, a)?,
            Alu::Popc { invert } => {
                let value = self.bit_count_source(a, invert)?;
                self.module.with_id(205, self.uint_ty, &[value])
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
                    let absent = self.module.with_id(170, self.bool_ty, &[msb, none]);
                    let top = self.uconst(31);
                    let clz = self.module.with_id(130, self.uint_ty, &[top, msb]);
                    self.module.with_id(169, self.uint_ty, &[absent, none, clz])
                } else {
                    msb
                }
            }
            Alu::BitRev => {
                let value = self.operand(a, false)?;
                self.module.with_id(204, self.uint_ty, &[value])
            }
            Alu::PackF16 { merge } => self.pack_f16(a, b, merge)?,
            Alu::F2ip => self.f2ip(a, b)?,
            Alu::Redux => {
                let value = self.operand(a, false)?;
                let scope = self.uconst(3);
                self.module.with_id(scale, self.uint_ty, &[scope, 0, value])
            }
            Alu::FloatSet {
                cmp,
                combine,
                input,
                flush,
            } => self.float_set(cmp, a, b, combine, input, flush)?,
            Alu::Frnd { mode } => {
                let bits = self.operand(a, true)?;
                let value = self.bitcast(self.float_ty, bits);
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
                    let value = self
                        .module
                        .with_id(202, self.int_ty, &[value, self.zero, width]);
                    self.bitcast(self.uint_ty, value)
                } else {
                    self.module
                        .with_id(203, self.uint_ty, &[value, self.zero, width])
                }
            }
            Alu::IAbs => {
                let value = self.operand(a, false)?;
                let signed = self.bitcast(self.int_ty, value);
                let neg = self.module.with_id(126, self.int_ty, &[signed]);
                let negative = self.bitcast(self.uint_ty, neg);
                let zero = self.bitcast(self.int_ty, self.zero);
                let flag = self.module.with_id(177, self.bool_ty, &[signed, zero]);
                self.module
                    .with_id(169, self.uint_ty, &[flag, negative, value])
            }
            Alu::LeaHi => {
                let value = self.operand(a, false)?;
                let amount = self.operand(b, false)?;
                let addend = self.operand(c, false)?;
                let shifted = self.module.with_id(194, self.uint_ty, &[value, amount]);
                self.module.with_id(128, self.uint_ty, &[shifted, addend])
            }
            Alu::MulHi => {
                let left = self.operand(a, false)?;
                let right = self.operand(b, false)?;
                let pair = self.module.with_id(151, self.pair_ty, &[left, right]);
                self.module.with_id(81, self.uint_ty, &[pair, 1])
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
        let is_zero = self.module.with_id(180, self.bool_ty, &[smaller, zero]);
        self.module
            .with_id(169, self.float_ty, &[is_zero, zero, product])
    }

    /// FFMA.DNZ. The fast shape is `Fma(b == 0 ? 0 : a, a == 0 ? 0 : b, c + 0)`.
    /// `c + 0` turns a -0 addend into +0, so a zero factor yields +0 + c.
    fn dnz_fma(&mut self, a: u32, b: u32, c: u32) -> u32 {
        let zero = self.fconst(0);
        let addend = self.module.with_id(129, self.float_ty, &[c, zero]);
        let a_zero = self.module.with_id(180, self.bool_ty, &[a, zero]);
        let b_zero = self.module.with_id(180, self.bool_ty, &[b, zero]);
        let factor_a = self.module.with_id(169, self.float_ty, &[b_zero, zero, a]);
        let factor_b = self.module.with_id(169, self.float_ty, &[a_zero, zero, b]);
        self.module
            .ext(self.float_ty, self.glsl, 50, &[factor_a, factor_b, addend])
    }

    /// Integer classification also works when host float comparisons flush inputs.
    /// Keep the sign of zero and leave normal numbers, infinities and NaNs intact.
    fn flush_f32(&mut self, value: u32) -> u32 {
        let bits = self.bitcast(self.uint_ty, value);
        let magnitude_mask = self.uconst(0x7fff_ffff);
        let magnitude = self
            .module
            .with_id(199, self.uint_ty, &[bits, magnitude_mask]);
        let smallest = self.uconst(0x0080_0000);
        let below = self
            .module
            .with_id(176, self.bool_ty, &[magnitude, smallest]);
        let sign_mask = self.uconst(0x8000_0000);
        let sign = self.module.with_id(199, self.uint_ty, &[bits, sign_mask]);
        let flushed = self.module.with_id(169, self.uint_ty, &[below, sign, bits]);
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
            let mut left = self.operand(a, true)?;
            let mut right = self.operand(b, true)?;
            if flush {
                left = self.native_flush_float(left);
                right = self.native_flush_float(right);
            }
            return Ok(self.float_comparison(code, left, right));
        }
        if matches!(cmp, Cmp::False) {
            return Ok(self.false_id);
        }
        if matches!(cmp, Cmp::True) {
            return Ok(self.true_id);
        }
        let left = self.operand(a, floating)?;
        let right = self.operand(b, floating)?;
        let opcode = if floating {
            match cmp {
                Cmp::Lt => 184,
                Cmp::Eq => 180,
                Cmp::Le => 188,
                Cmp::Gt => 186,
                Cmp::Ne => 182,
                Cmp::Ge => 190,
                _ => 180,
            }
        } else if signed {
            match cmp {
                Cmp::Lt => 177,
                Cmp::Eq => 170,
                Cmp::Le => 179,
                Cmp::Gt => 173,
                Cmp::Ne => 171,
                Cmp::Ge => 175,
                _ => 170,
            }
        } else {
            match cmp {
                Cmp::Lt => 176,
                Cmp::Eq => 170,
                Cmp::Le => 178,
                Cmp::Gt => 172,
                Cmp::Ne => 171,
                Cmp::Ge => 174,
                _ => 170,
            }
        };
        let left = if !floating && signed {
            self.bitcast(self.int_ty, left)
        } else {
            left
        };
        let right = if !floating && signed {
            self.bitcast(self.int_ty, right)
        } else {
            right
        };
        let left = if floating {
            self.bitcast(self.float_ty, left)
        } else {
            left
        };
        let right = if floating {
            self.bitcast(self.float_ty, right)
        } else {
            right
        };
        Ok(self.module.with_id(opcode, self.bool_ty, &[left, right]))
    }

    pub(super) fn shift(&mut self, opcode: u32, a: Operand, b: Operand) -> Result<u32, Error> {
        let left = self.operand(a, false)?;
        let amount = self.operand(b, false)?;
        Ok(self.module.with_id(opcode, self.uint_ty, &[left, amount]))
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
        let cmp = if signed { 177 } else { 176 };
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
        let less = self.module.with_id(cmp, self.bool_ty, &[l, r]);
        let minimum = self.guard(select);
        let take_left = self.module.with_id(164, self.bool_ty, &[less, minimum]);
        Ok(self
            .module
            .with_id(169, self.uint_ty, &[take_left, left, right]))
    }

    pub(super) fn mufu(&mut self, op: u8, a: Operand) -> Result<u32, Error> {
        let raw = self.operand(a, true)?;
        let mut value = self.bitcast(self.float_ty, raw);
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
                self.module.with_id(136, self.float_ty, &[one, value])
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
