//! Keep CMP and guarded CCMP operands across native CFG joins. Packed NZCV remains the
//! architectural value for publication and for consumers without a proof.
use super::a64::{
    ir::{Control, Expr, Insn, Stmt},
    ops::Op,
};
use super::emit::{Emitter, Temps};
use cranelift_codegen::ir::{InstBuilder, Value, condcodes::IntCC};
use std::collections::{BTreeMap, VecDeque};
use std::mem::offset_of;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Kind {
    narrow: bool,
    fallback: Option<u8>,
}

struct Definition<'a> {
    kind: Kind,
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
        kind: Kind {
            narrow: *op == Op::FlagsAdd32,
            fallback,
        },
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
                let packed = self.flags_sub(a, b, d.kind.narrow);
                self.cmp_kind = Some(d.kind);
                if let Some(guard) = guard {
                    self.b.def_var(self.cmp[2], guard);
                    let fallback = self.iconst(u64::from(d.kind.fallback.unwrap()) << 28);
                    self.b.ins().select(guard, packed, fallback)
                } else {
                    packed
                }
            }
            None => {
                let flags = self.expr(expr, temps);
                self.cmp_kind = None;
                flags
            }
        };
        self.store_cpu(offset_of!(cpu::Cpu, nzcv), packed);
    }

    pub(super) fn comparison_condition(&mut self, cc: u64) -> Option<Value> {
        let kind = self.cmp_kind?;
        let (code, cond) = condition(cc)?;
        let mut a = self.b.use_var(self.cmp[0]);
        let mut b = self.b.use_var(self.cmp[1]);
        if kind.narrow {
            a = self.r32(a);
            b = self.r32(b);
        }
        let pred = self.b.ins().icmp(code, a, b);
        let pred = self.bool64(pred);
        Some(if let Some(literal) = kind.fallback {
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

// None is packed/unknown; absent entries have no reachable predecessor yet.
pub(super) fn incoming(
    insns: &BTreeMap<u64, Insn>,
    entries: &[u64],
) -> BTreeMap<u64, Option<Kind>> {
    let root = [*insns.first_key_value().unwrap().0];
    let entries = if entries.is_empty() {
        &root[..]
    } else {
        entries
    };
    let mut state = entries
        .iter()
        .map(|&pc| (pc, None))
        .collect::<BTreeMap<_, _>>();
    let mut queue = entries.iter().copied().collect::<VecDeque<_>>();
    while let Some(pc) = queue.pop_front() {
        let insn = &insns[&pc];
        let mut out = state[&pc];
        for stmt in &insn.stmts {
            match stmt {
                Stmt::SetNzcv(e) => out = definition(e).map(|proof| proof.kind),
                Stmt::FpCompare(_)
                | Stmt::Call(_)
                | Stmt::CallIndirect(_)
                | Stmt::Svc(_)
                | Stmt::CpuOp(_)
                | Stmt::Service { .. }
                | Stmt::ZeroPair(_) => out = None,
                _ => {}
            }
        }
        let edges = match insn.control() {
            Control::Jump(t) => [Some(t), None],
            Control::JumpIf(t) => [Some(t), Some(insn.next())],
            Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
                [Some(insn.next()), None]
            }
            _ => [None, None],
        };
        for target in edges
            .into_iter()
            .flatten()
            .filter(|t| insns.contains_key(t))
        {
            let merged = match state.get(&target) {
                Some(old) if *old != out => None,
                _ => out,
            };
            if state.insert(target, merged) != Some(merged) {
                queue.push_back(target);
            }
        }
    }
    state
}

fn condition(cc: u64) -> Option<(IntCC, cpu::Cond)> {
    use IntCC::*;
    Some(match cc {
        0 => (Equal, cpu::Cond::Eq),
        1 => (NotEqual, cpu::Cond::Ne),
        2 => (UnsignedGreaterThanOrEqual, cpu::Cond::Cs),
        3 => (UnsignedLessThan, cpu::Cond::Cc),
        8 => (UnsignedGreaterThan, cpu::Cond::Hi),
        9 => (UnsignedLessThanOrEqual, cpu::Cond::Ls),
        10 => (SignedGreaterThanOrEqual, cpu::Cond::Ge),
        11 => (SignedLessThan, cpu::Cond::Lt),
        12 => (SignedGreaterThan, cpu::Cond::Gt),
        13 => (SignedLessThanOrEqual, cpu::Cond::Le),
        _ => return None,
    })
}
