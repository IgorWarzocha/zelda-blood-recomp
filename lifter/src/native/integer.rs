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
}
