//! Keep CMP operands across native CFG joins. Packed NZCV remains the
//! architectural value for publication and for consumers without a proof.
use super::a64::{
    ir::{Control, Expr, Insn, Stmt},
    ops::Op,
};
use cranelift_codegen::ir::condcodes::IntCC;
use std::collections::{BTreeMap, VecDeque};

pub(super) fn definition(expr: &Expr) -> Option<(bool, u8, u8)> {
    let Expr::Op(op @ (Op::FlagsAdd32 | Op::FlagsAdd64), args) = expr else {
        return None;
    };
    let [Expr::Tmp(a), Expr::Op(Op::Not, rhs), Expr::Const(1)] = &args[..] else {
        return None;
    };
    let [Expr::Tmp(b)] = &rhs[..] else {
        return None;
    };
    Some((*op == Op::FlagsAdd32, *a, *b))
}

// None is packed/unknown; absent entries have no reachable predecessor yet.
pub(super) fn incoming(insns: &BTreeMap<u64, Insn>) -> BTreeMap<u64, Option<bool>> {
    let head = *insns.first_key_value().unwrap().0;
    let mut state = BTreeMap::from([(head, None)]);
    let mut queue = VecDeque::from([head]);
    while let Some(pc) = queue.pop_front() {
        let insn = &insns[&pc];
        let mut out = state[&pc];
        for stmt in &insn.stmts {
            match stmt {
                Stmt::SetNzcv(e) => out = definition(e).map(|(width, _, _)| width),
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

pub(super) fn condition(cc: u64) -> Option<IntCC> {
    use IntCC::*;
    Some(match cc {
        0 => Equal,
        1 => NotEqual,
        2 => UnsignedGreaterThanOrEqual,
        3 => UnsignedLessThan,
        8 => UnsignedGreaterThan,
        9 => UnsignedLessThanOrEqual,
        10 => SignedGreaterThanOrEqual,
        11 => SignedLessThan,
        12 => SignedGreaterThan,
        13 => SignedLessThanOrEqual,
        _ => return None,
    })
}
