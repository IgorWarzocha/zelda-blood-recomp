//! Scalar arithmetic, comparisons and bitwise arithmetic lowering.
use super::*;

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
            Alu::FMul | Alu::FAdd | Alu::FFma | Alu::FMin | Alu::FMax => {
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
                    Alu::FMin => self
                        .module
                        .ext(self.float_ty, self.glsl, 37, &[left, right]),
                    Alu::FMax => self
                        .module
                        .ext(self.float_ty, self.glsl, 40, &[left, right]),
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
            Alu::F2I { signed } => {
                let bits = self.operand(a, true)?;
                let float = self.bitcast(self.float_ty, bits);
                let trunc = self.module.ext(self.float_ty, self.glsl, 3, &[float]);
                let ty = if signed { self.int_ty } else { self.uint_ty };
                let opcode = if signed { 110 } else { 109 };
                let converted = self.module.with_id(opcode, ty, &[trunc]);
                if signed {
                    self.bitcast(self.uint_ty, converted)
                } else {
                    converted
                }
            }
            Alu::I2F { signed } => {
                let raw = self.operand(a, false)?;
                let (ty, opcode) = if signed {
                    (self.int_ty, 111)
                } else {
                    (self.uint_ty, 112)
                };
                let source = if signed {
                    self.bitcast(self.int_ty, raw)
                } else {
                    raw
                };
                let float = self.module.with_id(opcode, self.float_ty, &[source]);
                let _ = ty;
                self.bitcast(self.uint_ty, float)
            }
            Alu::IMnmx { signed, select } => self.imnmx(a, b, signed, select)?,
            Alu::Mufu { op } => self.mufu(op, a)?,
            Alu::HAdd2 => self.hadd(a, b)?,
            Alu::HMul2 => self.hmul(a, b)?,
            Alu::HFma => self.hfma(a, b, c)?,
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
            Alu::PackF16 => self.pack_f16(a, b)?,
            Alu::F2ip => self.f2ip(a, b)?,
            Alu::Redux => {
                let value = self.operand(a, false)?;
                let scope = self.uconst(3);
                self.module.with_id(scale, self.uint_ty, &[scope, 0, value])
            }
            Alu::Bits {
                cmp,
                floating,
                signed,
            } => {
                let flag = self.compare(floating, signed, cmp, a, b)?;
                let ones = self.uconst(u32::MAX);
                self.module
                    .with_id(169, self.uint_ty, &[flag, ones, self.zero])
            }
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
            let left = self.bitcast(self.float_ty, left);
            let right = self.bitcast(self.float_ty, right);
            if code == 7 || code == 8 {
                let a_nan = self.module.with_id(156, self.bool_ty, &[left]);
                let b_nan = self.module.with_id(156, self.bool_ty, &[right]);
                let any = self.module.with_id(166, self.bool_ty, &[a_nan, b_nan]);
                return Ok(if code == 8 {
                    any
                } else {
                    self.module.with_id(168, self.bool_ty, &[any])
                });
            }
            let opcode = match code & 7 {
                1 => 184,
                2 => 180,
                3 => 188,
                4 => 186,
                5 => 182,
                6 => 190,
                _ => unreachable!(),
            } + u32::from(code >= 8);
            return Ok(self.module.with_id(opcode, self.bool_ty, &[left, right]));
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
        let ones = self.uconst(u32::MAX);
        let mut acc = self.zero;
        for bit in 0..8 {
            if lut & (1 << bit) == 0 {
                continue;
            }
            let mut term = ones;
            term = self.mask(term, a, bit & 4 != 0);
            term = self.mask(term, b, bit & 2 != 0);
            term = self.mask(term, c, bit & 1 != 0);
            acc = self.module.with_id(197, self.uint_ty, &[acc, term]);
        }
        Ok(acc)
    }

    pub(super) fn mask(&mut self, term: u32, value: u32, positive: bool) -> u32 {
        let value = if positive {
            value
        } else {
            self.module.with_id(200, self.uint_ty, &[value])
        };
        self.module.with_id(199, self.uint_ty, &[term, value])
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
