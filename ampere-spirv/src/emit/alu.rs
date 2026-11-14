//! Scalar arithmetic, comparisons and bitwise arithmetic lowering.
use super::*;
mod logic;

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
                let left = self.bitcast(self.float_ty, left_bits);
                let right = self.bitcast(self.float_ty, right_bits);
                let third = self.bitcast(self.float_ty, third_bits);
                let mut value = match op {
                    Alu::FAdd => self.module.with_id(129, self.float_ty, &[left, right]),
                    Alu::FFma => {
                        self.module
                            .ext(self.float_ty, self.glsl, 50, &[left, right, third])
                    }
                    Alu::FFmaDnz { flush } => self.dnz_fma(left, right, third, flush),
                    Alu::FMin => self
                        .module
                        .ext(self.float_ty, self.glsl, 37, &[left, right]),
                    Alu::FMax => self
                        .module
                        .ext(self.float_ty, self.glsl, 40, &[left, right]),
                    Alu::FMulDnz { flush } => {
                        let product = self.module.fmul(self.float_ty, left, right);
                        self.dnz_product(left, right, product, flush)
                    }
                    _ => self.module.fmul(self.float_ty, left, right),
                };
                if !matches!(scale, 0 | 4) {
                    let factor = self.fconst(scale_bits(scale));
                    value = self.module.fmul(self.float_ty, value, factor);
                }
                if sat {
                    let zero = self.fconst(0);
                    let one = self.fconst(0x3f80_0000);
                    value = self
                        .module
                        .ext(self.float_ty, self.glsl, 43, &[value, zero, one]);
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
            Alu::Popc => {
                let value = self.operand(a, false)?;
                self.module.with_id(205, self.uint_ty, &[value])
            }
            Alu::Flo => {
                let value = self.operand(a, false)?;
                let signed = self.bitcast(self.int_ty, value);
                let msb = self.module.ext(self.int_ty, self.glsl, 74, &[signed]);
                self.bitcast(self.uint_ty, msb)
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
            Alu::Sext => {
                let value = self.operand(a, false)?;
                let amount = self.operand(b, false)?;
                let widened = self.module.with_id(196, self.uint_ty, &[value, amount]);
                let signed = self.bitcast(self.int_ty, widened);
                let shifted = self.module.with_id(195, self.int_ty, &[signed, amount]);
                self.bitcast(self.uint_ty, shifted)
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

    /// FMUL.DNZ. Without FTZ, `NMin(|a|, |b|) == 0 ? +0 : a * b` is exact IEEE
    /// arithmetic and the shape Mesa turns into `fmulz`. With FTZ a subnormal
    /// factor must count as zero, which that compare does only after the module
    /// declares DenormFlushToZero for 32 bits. Otherwise the select tests
    /// `|x| < smallest normal` itself.
    fn dnz_product(&mut self, a: u32, b: u32, product: u32, flush: bool) -> u32 {
        if flush && !self.dnz_uses_declared_flush() {
            let zero = self.fconst(0);
            return self.dnz_flushed_select(a, b, product, zero);
        }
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
    fn dnz_fma(&mut self, a: u32, b: u32, c: u32, flush: bool) -> u32 {
        let zero = self.fconst(0);
        let addend = self.module.with_id(129, self.float_ty, &[c, zero]);
        if flush && !self.dnz_uses_declared_flush() {
            let fma = self.module.ext(self.float_ty, self.glsl, 50, &[a, b, c]);
            return self.dnz_flushed_select(a, b, fma, addend);
        }
        let a_zero = self.module.with_id(180, self.bool_ty, &[a, zero]);
        let b_zero = self.module.with_id(180, self.bool_ty, &[b, zero]);
        let factor_a = self.module.with_id(169, self.float_ty, &[b_zero, zero, a]);
        let factor_b = self.module.with_id(169, self.float_ty, &[a_zero, zero, b]);
        self.module
            .ext(self.float_ty, self.glsl, 50, &[factor_a, factor_b, addend])
    }

    fn dnz_flushed_select(&mut self, a: u32, b: u32, value: u32, flushed: u32) -> u32 {
        let below_a = self.factor_below_normal(a);
        let below_b = self.factor_below_normal(b);
        let either = self.module.with_id(166, self.bool_ty, &[below_a, below_b]);
        self.module
            .with_id(169, self.float_ty, &[either, flushed, value])
    }

    fn factor_below_normal(&mut self, value: u32) -> u32 {
        let abs = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
        let smallest = self.fconst(0x0080_0000);
        self.module.with_id(184, self.bool_ty, &[abs, smallest])
    }

    pub(super) fn compare(
        &mut self,
        floating: bool,
        signed: bool,
        cmp: Cmp,
        a: Operand,
        b: Operand,
    ) -> Result<u32, Error> {
        if let Cmp::Float(code) = cmp {
            if code == 0 {
                return Ok(self.false_id);
            }
            if code == 15 {
                return Ok(self.true_id);
            }
            let left = self.operand(a, true)?;
            let right = self.operand(b, true)?;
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
