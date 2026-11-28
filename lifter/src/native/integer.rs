// Adapted from Kirikae clif.rs @ 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::{ir::Expr, ops::Op};
use super::emit::{Emitter, Temps};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Value, types};
const I64: cranelift_codegen::ir::Type = types::I64;
const I32: cranelift_codegen::ir::Type = types::I32;
impl Emitter<'_, '_> {
    pub(super) fn r32(&mut self, v: Value) -> Value {
        self.b.ins().ireduce(I32, v)
    }

    pub(super) fn z64(&mut self, v: Value) -> Value {
        self.b.ins().uextend(I64, v)
    }

    pub(super) fn bool64(&mut self, v: Value) -> Value {
        self.b.ins().uextend(I64, v)
    }

    pub(super) fn op(&mut self, op: Op, args: &[Expr], t: &Temps) -> Value {
        let k = |i: usize| match args.get(i) {
            Some(Expr::Const(v)) => Some(*v),
            _ => None,
        };
        match op {
            Op::Ubfm64
            | Op::Ubfm32
            | Op::Sbfm64
            | Op::Sbfm32
            | Op::Bfm64
            | Op::Bfm32
            | Op::Extr64
            | Op::Extr32
            | Op::Cond => {
                if let Some(v) = self.op_with_immediates(op, args, t, &k) {
                    return v;
                }
            }
            _ => {}
        }
        let v: Vec<Value> = args.iter().map(|a| self.expr(a, t)).collect();
        match op {
            Op::Add => self.b.ins().iadd(v[0], v[1]),
            Op::Sub => self.b.ins().isub(v[0], v[1]),
            Op::And => self.b.ins().band(v[0], v[1]),
            Op::Or => self.b.ins().bor(v[0], v[1]),
            Op::Xor => self.b.ins().bxor(v[0], v[1]),
            Op::Not => self.b.ins().bnot(v[0]),
            Op::Mul => self.b.ins().imul(v[0], v[1]),
            Op::Zext8 => self.b.ins().band_imm_u(v[0], 0xff),
            Op::Zext16 => self.b.ins().band_imm_u(v[0], 0xffff),
            Op::Zext32 => self.b.ins().band_imm_u(v[0], 0xffff_ffff),
            Op::Sext8 | Op::Sext16 | Op::Sext32 => {
                let ty = match op {
                    Op::Sext8 => types::I8,
                    Op::Sext16 => types::I16,
                    _ => I32,
                };
                let narrow = self.b.ins().ireduce(ty, v[0]);
                self.b.ins().sextend(I64, narrow)
            }
            Op::Lsl64 => self.b.ins().ishl(v[0], v[1]),
            Op::Lsr64 => self.b.ins().ushr(v[0], v[1]),
            Op::Asr64 => self.b.ins().sshr(v[0], v[1]),
            Op::Ror64 => self.b.ins().rotr(v[0], v[1]),
            Op::Lsl32 | Op::Lsr32 | Op::Asr32 | Op::Ror32 => {
                let a = self.r32(v[0]);
                let s = self.r32(v[1]);
                let r = match op {
                    Op::Lsl32 => self.b.ins().ishl(a, s),
                    Op::Lsr32 => self.b.ins().ushr(a, s),
                    Op::Asr32 => self.b.ins().sshr(a, s),
                    _ => self.b.ins().rotr(a, s),
                };
                self.z64(r)
            }
            Op::Smulh => self.b.ins().smulhi(v[0], v[1]),
            Op::Umulh => self.b.ins().umulhi(v[0], v[1]),
            Op::Clz64 => self.b.ins().clz(v[0]),
            Op::Rbit64 => self.b.ins().bitrev(v[0]),
            Op::Rev64 => self.b.ins().bswap(v[0]),
            Op::Clz32 | Op::Rbit32 | Op::Rev32 => {
                let a = self.r32(v[0]);
                let r = match op {
                    Op::Clz32 => self.b.ins().clz(a),
                    Op::Rbit32 => self.b.ins().bitrev(a),
                    _ => self.b.ins().bswap(a),
                };
                self.z64(r)
            }
            Op::FlagsAdd64 => self.flags_add(v[0], v[1], v[2], false),
            Op::FlagsAdd32 => self.flags_add(v[0], v[1], v[2], true),
            Op::FlagsLogic64 | Op::FlagsLogic32 => {
                let narrow = op == Op::FlagsLogic32;
                let r = if narrow { self.r32(v[0]) } else { v[0] };
                let sign = self.b.ins().ushr_imm_u(r, if narrow { 31 } else { 63 });
                let n = if narrow { self.z64(sign) } else { sign };
                let z = self.b.ins().icmp_imm_u(IntCC::Equal, r, 0);
                let z = self.bool64(z);
                let n = self.b.ins().ishl_imm_u(n, 31);
                let z = self.b.ins().ishl_imm_u(z, 30);
                self.b.ins().bor(n, z)
            }
            Op::Carry => {
                let s = self.b.ins().ushr_imm_u(v[0], 29);
                self.b.ins().band_imm_u(s, 1)
            }
            Op::Select => self.b.ins().select(v[0], v[1], v[2]),
            Op::Eq | Op::Ne => {
                let cc = if op == Op::Eq {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let c = self.b.ins().icmp(cc, v[0], v[1]);
                self.bool64(c)
            }
            Op::Bit => {
                let s = self.b.ins().ushr(v[0], v[1]);
                self.b.ins().band_imm_u(s, 1)
            }
            _ => self.extra_scalar(op, &v),
        }
    }
    pub(super) fn flags_add(&mut self, a: Value, b: Value, carry: Value, narrow: bool) -> Value {
        let (a, b, cin) = if narrow {
            (self.r32(a), self.r32(b), self.r32(carry))
        } else {
            (a, b, carry)
        };
        let cin = self.b.ins().band_imm_u(cin, 1);
        let r1 = self.b.ins().iadd(a, b);
        let c1 = self.b.ins().icmp(IntCC::UnsignedLessThan, r1, a);
        let r = self.b.ins().iadd(r1, cin);
        let c2 = self.b.ins().icmp(IntCC::UnsignedLessThan, r, r1);
        let c = self.b.ins().bor(c1, c2);
        let ar = self.b.ins().bxor(a, r);
        let br = self.b.ins().bxor(b, r);
        let ov = self.b.ins().band(ar, br);
        self.pack_arithmetic_flags(r, c, ov, narrow)
    }

    pub(super) fn flags_sub(&mut self, a: Value, b: Value, narrow: bool) -> Value {
        let (a, b) = if narrow {
            (self.r32(a), self.r32(b))
        } else {
            (a, b)
        };
        let r = self.b.ins().isub(a, b);
        let c = self.b.ins().icmp(IntCC::UnsignedGreaterThanOrEqual, a, b);
        let ab = self.b.ins().bxor(a, b);
        let ar = self.b.ins().bxor(a, r);
        let ov = self.b.ins().band(ab, ar);
        self.pack_arithmetic_flags(r, c, ov, narrow)
    }

    fn pack_arithmetic_flags(&mut self, r: Value, c: Value, ov: Value, narrow: bool) -> Value {
        let top = if narrow { 31 } else { 63 };
        let v = self.b.ins().ushr_imm_u(ov, top);
        let n = self.b.ins().ushr_imm_u(r, top);
        let z = self.b.ins().icmp_imm_u(IntCC::Equal, r, 0);
        let (n, v) = if narrow {
            (self.z64(n), self.z64(v))
        } else {
            (n, v)
        };
        let (z, c) = (self.bool64(z), self.bool64(c));
        let n = self.b.ins().ishl_imm_u(n, 31);
        let z = self.b.ins().ishl_imm_u(z, 30);
        let c = self.b.ins().ishl_imm_u(c, 29);
        let v = self.b.ins().ishl_imm_u(v, 28);
        let nz = self.b.ins().bor(n, z);
        let cv = self.b.ins().bor(c, v);
        self.b.ins().bor(nz, cv)
    }

    fn op_with_immediates(
        &mut self,
        op: Op,
        args: &[Expr],
        t: &Temps,
        k: &dyn Fn(usize) -> Option<u64>,
    ) -> Option<Value> {
        let i = |v: u64| v as i64;
        Some(match op {
            Op::Ubfm64 | Op::Ubfm32 => {
                let (r, wm, tm) = (k(1)?, k(2)?, k(3)?);
                let src = self.expr(&args[0], t);
                let rot = if op == Op::Ubfm64 {
                    self.b.ins().rotr_imm_u(src, i(r))
                } else {
                    let s = self.r32(src);
                    let r32 = self.b.ins().rotr_imm_u(s, i(r));
                    self.z64(r32)
                };
                self.b.ins().band_imm_u(rot, i(wm & tm))
            }
            Op::Sbfm64 | Op::Sbfm32 => {
                let (r, s, wm, tm) = (k(1)?, k(2)?, k(3)?, k(4)?);
                let src = self.expr(&args[0], t);
                let rot = if op == Op::Sbfm64 {
                    self.b.ins().rotr_imm_u(src, i(r))
                } else {
                    let s32 = self.r32(src);
                    let r32 = self.b.ins().rotr_imm_u(s32, i(r));
                    self.z64(r32)
                };
                let bot = self.b.ins().band_imm_u(rot, i(wm));
                let up = self.b.ins().ishl_imm_u(src, i(63 - s));
                let top = self.b.ins().sshr_imm_u(up, 63);
                let top = self.b.ins().band_imm_u(top, i(!tm));
                let bot = self.b.ins().band_imm_u(bot, i(tm));
                let r = self.b.ins().bor(top, bot);
                if op == Op::Sbfm32 {
                    self.b.ins().band_imm_u(r, 0xffff_ffff)
                } else {
                    r
                }
            }
            Op::Bfm64 | Op::Bfm32 => {
                let (r, wm, tm) = (k(2)?, k(3)?, k(4)?);
                let dst = self.expr(&args[0], t);
                let src = self.expr(&args[1], t);
                let rot = if op == Op::Bfm64 {
                    self.b.ins().rotr_imm_u(src, i(r))
                } else {
                    let s32 = self.r32(src);
                    let r32 = self.b.ins().rotr_imm_u(s32, i(r));
                    self.z64(r32)
                };
                let keep = self.b.ins().band_imm_u(dst, i(!wm));
                let ins = self.b.ins().band_imm_u(rot, i(wm));
                let bot = self.b.ins().bor(keep, ins);
                let keep = self.b.ins().band_imm_u(dst, i(!tm));
                let bot = self.b.ins().band_imm_u(bot, i(tm));
                let res = self.b.ins().bor(keep, bot);
                if op == Op::Bfm32 {
                    self.b.ins().band_imm_u(res, 0xffff_ffff)
                } else {
                    res
                }
            }
            Op::Extr64 | Op::Extr32 => {
                let lsb = k(2)?;
                let hi = self.expr(&args[0], t);
                let lo = self.expr(&args[1], t);
                let width = if op == Op::Extr64 { 64 } else { 32 };
                let (hi, lo) = if width == 32 {
                    (self.r32(hi), self.r32(lo))
                } else {
                    (hi, lo)
                };
                let r = if lsb == 0 {
                    lo
                } else {
                    let l = self.b.ins().ushr_imm_u(lo, i(lsb));
                    let h = self.b.ins().ishl_imm_u(hi, i(width - lsb));
                    self.b.ins().bor(l, h)
                };
                if width == 32 { self.z64(r) } else { r }
            }
            Op::Cond => {
                let cc = k(1)?;
                if matches!(args[0], Expr::Nzcv)
                    && let Some(result) = self.comparison_condition(cc)
                {
                    return Some(result);
                }
                let nzcv = self.expr(&args[0], t);
                let flag = |l: &mut Self, bit: i64| {
                    let s = l.b.ins().ushr_imm_u(nzcv, bit);
                    l.b.ins().band_imm_u(s, 1)
                };
                let base = match (cc >> 1) & 7 {
                    0 => flag(self, 30),
                    1 => flag(self, 29),
                    2 => flag(self, 31),
                    3 => flag(self, 28),
                    4 => {
                        let c = flag(self, 29);
                        let z = flag(self, 30);
                        let nz = self.b.ins().bxor_imm_u(z, 1);
                        self.b.ins().band(c, nz)
                    }
                    5 | 6 => {
                        let n = flag(self, 31);
                        let v = flag(self, 28);
                        let x = self.b.ins().bxor(n, v);
                        let ge = self.b.ins().bxor_imm_u(x, 1);
                        if (cc >> 1) & 7 == 5 {
                            ge
                        } else {
                            let z = flag(self, 30);
                            let nz = self.b.ins().bxor_imm_u(z, 1);
                            self.b.ins().band(ge, nz)
                        }
                    }
                    _ => self.iconst(1),
                };
                if cc & 1 == 1 && cc != 15 {
                    self.b.ins().bxor_imm_u(base, 1)
                } else {
                    base
                }
            }
            _ => return None,
        })
    }

    fn extra_scalar(&mut self, op: Op, v: &[Value]) -> Value {
        match op {
            Op::Udiv64 | Op::Udiv32 | Op::Sdiv64 | Op::Sdiv32 => self.divide(op, v[0], v[1]),
            Op::Cls64 | Op::Cls32 => {
                let narrow = op == Op::Cls32;
                let a = if narrow { self.r32(v[0]) } else { v[0] };
                let sign = self.b.ins().sshr_imm_u(a, if narrow { 31 } else { 63 });
                let bits = self.b.ins().bxor(a, sign);
                let leading = self.b.ins().clz(bits);
                let result = self.b.ins().iadd_imm_u(leading, -1);
                if narrow { self.z64(result) } else { result }
            }
            Op::Rev32x2 => {
                let swapped = self.b.ins().bswap(v[0]);
                self.b.ins().rotr_imm_u(swapped, 32)
            }
            Op::Rev16x4 | Op::Rev16x2 => {
                let mask = if op == Op::Rev16x2 {
                    0x00ff00ff
                } else {
                    0x00ff00ff00ff00ff
                };
                let lo = self.b.ins().band_imm_u(v[0], mask);
                let lo = self.b.ins().ishl_imm_u(lo, 8);
                let hi = self.b.ins().ushr_imm_u(v[0], 8);
                let hi = self.b.ins().band_imm_u(hi, mask);
                self.b.ins().bor(lo, hi)
            }
            _ => unreachable!("validated extra scalar operation"),
        }
    }

    fn divide(&mut self, op: Op, a: Value, b: Value) -> Value {
        let narrow = matches!(op, Op::Udiv32 | Op::Sdiv32);
        let signed = matches!(op, Op::Sdiv32 | Op::Sdiv64);
        let (a, b) = if narrow {
            (self.r32(a), self.r32(b))
        } else {
            (a, b)
        };
        let ty = if narrow { types::I32 } else { types::I64 };
        let zero = self.b.ins().iconst(ty, 0);
        let one = self.b.ins().iconst(ty, 1);
        let is_zero = self.b.ins().icmp_imm_u(IntCC::Equal, b, 0);
        let safe_b = self.b.ins().select(is_zero, one, b);
        let quotient = if signed {
            let minimum = if narrow { i32::MIN as i64 } else { i64::MIN };
            let is_min = self.b.ins().icmp_imm_u(IntCC::Equal, a, minimum);
            let is_minus_one = self.b.ins().icmp_imm_u(IntCC::Equal, b, -1);
            let overflow = self.b.ins().band(is_min, is_minus_one);
            let safe_b = self.b.ins().select(overflow, one, safe_b);
            // Dividing MIN by one produces MIN, the required guest result for
            // MIN/-1, without ever executing the host overflow case.
            self.b.ins().sdiv(a, safe_b)
        } else {
            self.b.ins().udiv(a, safe_b)
        };
        let result = self.b.ins().select(is_zero, zero, quotient);
        if narrow { self.z64(result) } else { result }
    }
}
