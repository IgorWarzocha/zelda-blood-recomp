//! Keep CMP, CCMP and FCMP operands across native CFG joins. Packed NZCV remains the
//! architectural value for publication and for consumers without a proof.
use super::a64::{ir::Expr, ops::Op};
use super::emit::{Emitter, Temps};
use cranelift_codegen::ir::{
    InstBuilder, Value,
    condcodes::{FloatCC, IntCC},
};
use std::mem::offset_of;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Integer { narrow: bool, fallback: Option<u8> },
    Float { wide: bool },
}

pub(super) fn integer(expr: &Expr) -> Option<Kind> {
    definition(expr).map(|d| Kind::Integer {
        narrow: d.narrow,
        fallback: d.fallback,
    })
}

struct Definition<'a> {
    narrow: bool,
    fallback: Option<u8>,
    a: &'a Expr,
    b: &'a Expr,
    guard: Option<&'a Expr>,
}

fn definition(expr: &Expr) -> Option<Definition<'_>> {
    let (expr, guard, fallback) = match expr {
        Expr::Op(Op::Select, args) => {
            let [
                guard @ Expr::Op(Op::Cond, cond),
                flags,
                Expr::Const(literal),
            ] = args.as_slice()
            else {
                return None;
            };
            if !matches!(cond.as_slice(), [Expr::Nzcv, Expr::Const(0..=15)])
                || *literal & !0xf000_0000 != 0
            {
                return None;
            }
            (flags, Some(guard), Some((*literal >> 28) as u8))
        }
        _ => (expr, None, None),
    };
    let Expr::Op(op @ (Op::FlagsAdd32 | Op::FlagsAdd64), args) = expr else {
        return None;
    };
    let [a, Expr::Op(Op::Not, rhs), Expr::Const(1)] = args.as_slice() else {
        return None;
    };
    let [b] = rhs.as_slice() else { return None };
    let pure_operand = |expr: &Expr| {
        matches!(
            expr,
            Expr::Tmp(_) | Expr::Const(_) | Expr::Reg(_) | Expr::Sp
        )
    };
    if !pure_operand(a) || !pure_operand(b) {
        return None;
    }
    Some(Definition {
        narrow: *op == Op::FlagsAdd32,
        fallback,
        a,
        b,
        guard,
    })
}

impl Emitter<'_, '_> {
    pub(super) fn set_comparison_or_flags(&mut self, expr: &Expr, temps: &Temps) {
        let packed = match definition(expr) {
            Some(d) => {
                // The guard reads the previous architectural flags/receipt.
                // A skipped compare supplies just the literal flags.
                let guard = d.guard.map(|g| self.expr(g, temps));
                let a = self.expr(d.a, temps);
                let b = self.expr(d.b, temps);
                self.b.def_var(self.cmp[0], a);
                self.b.def_var(self.cmp[1], b);
                let packed = self.flags_sub(a, b, d.narrow);
                if let Some(guard) = guard {
                    self.b.def_var(self.cmp[2], guard);
                    let fallback = self.iconst(u64::from(d.fallback.unwrap()) << 28);
                    self.b.ins().select(guard, packed, fallback)
                } else {
                    packed
                }
            }
            None => self.expr(expr, temps),
        };
        self.store_cpu(offset_of!(crate::cpu_abi::Cpu, nzcv), packed);
    }

    pub(super) fn comparison_condition(&mut self, cc: u64) -> Option<Value> {
        let kind = self.cmp_kind?;
        let mut a = self.b.use_var(self.cmp[0]);
        let mut b = self.b.use_var(self.cmp[1]);
        let (narrow, fallback) = match kind {
            Kind::Float { wide } => {
                let code = float_condition(cc)?;
                let a = self.fp_scalar(a, wide);
                let b = self.fp_scalar(b, wide);
                let pred = self.b.ins().fcmp(code, a, b);
                return Some(self.bool64(pred));
            }
            Kind::Integer { narrow, fallback } => (narrow, fallback),
        };
        let (code, cond) = condition(cc)?;
        if narrow {
            a = self.r32(a);
            b = self.r32(b);
        }
        let pred = self.b.ins().icmp(code, a, b);
        let pred = self.bool64(pred);
        Some(if let Some(literal) = fallback {
            let guard = self.b.use_var(self.cmp[2]);
            if cond.eval_packed(u64::from(literal) << 28) {
                let skipped = self.b.ins().bxor_imm_u(guard, 1);
                self.b.ins().bor(skipped, pred)
            } else {
                self.b.ins().band(guard, pred)
            }
        } else {
            pred
        })
    }
}

// FCMP yields NZCV = 1000 (LT), 0110 (EQ), 0010 (GT), or 0011 (unordered).
fn float_condition(cc: u64) -> Option<FloatCC> {
    use FloatCC::*;
    Some(match cc {
        0 => Equal,
        1 => NotEqual,
        2 | 5 => UnorderedOrGreaterThanOrEqual,
        3 | 4 => LessThan,
        6 => Unordered,
        7 => Ordered,
        8 => UnorderedOrGreaterThan,
        9 => LessThanOrEqual,
        10 => GreaterThanOrEqual,
        11 => UnorderedOrLessThan,
        12 => GreaterThan,
        13 => UnorderedOrLessThanOrEqual,
        _ => return None,
    })
}

fn condition(cc: u64) -> Option<(IntCC, crate::cpu_abi::Cond)> {
    use IntCC::*;
    Some(match cc {
        0 => (Equal, crate::cpu_abi::Cond::Eq),
        1 => (NotEqual, crate::cpu_abi::Cond::Ne),
        2 => (UnsignedGreaterThanOrEqual, crate::cpu_abi::Cond::Cs),
        3 => (UnsignedLessThan, crate::cpu_abi::Cond::Cc),
        8 => (UnsignedGreaterThan, crate::cpu_abi::Cond::Hi),
        9 => (UnsignedLessThanOrEqual, crate::cpu_abi::Cond::Ls),
        10 => (SignedGreaterThanOrEqual, crate::cpu_abi::Cond::Ge),
        11 => (SignedLessThan, crate::cpu_abi::Cond::Lt),
        12 => (SignedGreaterThan, crate::cpu_abi::Cond::Gt),
        13 => (SignedLessThanOrEqual, crate::cpu_abi::Cond::Le),
        _ => return None,
    })
}
