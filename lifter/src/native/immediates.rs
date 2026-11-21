// Adapted from Kirikae clif.rs @ 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../LICENSE-Kirikae.
use super::a64::{ir::Expr, ops::Op};
use super::emit::{Emitter, Temps};
use cranelift_codegen::ir::{InstBuilder, Value};
impl Emitter<'_, '_> {
    pub(super) fn op_with_immediates(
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
                if matches!(args[0], super::a64::ir::Expr::Nzcv)
                    && let Some(narrow) = self.cmp_narrow
                    && let Some(code) = super::compare::condition(cc)
                {
                    let [mut a, mut b] = self.cmp.map(|v| self.b.use_var(v));
                    if narrow {
                        a = self.r32(a);
                        b = self.r32(b);
                    }
                    let result = self.b.ins().icmp(code, a, b);
                    return Some(self.bool64(result));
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
}
