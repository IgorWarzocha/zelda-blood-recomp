// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
use super::ir::*;
use super::ops::Op;
pub(super) fn field(w: u32, lo: u32, bits: u32) -> u32 {
    (w >> lo) & ((1 << bits) - 1)
}

pub(super) fn rz(n: u32) -> Expr {
    if n == 31 { c(0) } else { Expr::Reg(n as u8) }
}

pub(super) fn rsp(n: u32) -> Expr {
    if n == 31 {
        Expr::Sp
    } else {
        Expr::Reg(n as u8)
    }
}

pub(super) fn wz(out: &mut Vec<Stmt>, n: u32, e: Expr) {
    if n != 31 {
        out.push(Stmt::SetReg(n as u8, e));
    }
}

pub(super) fn wsp(out: &mut Vec<Stmt>, n: u32, e: Expr) {
    out.push(if n == 31 {
        Stmt::SetSp(e)
    } else {
        Stmt::SetReg(n as u8, e)
    });
}

pub(super) fn width(e: Expr, sf: bool) -> Expr {
    if sf { e } else { op1(Op::Zext32, e) }
}

pub(super) fn shift_op(kind: u32, sf: bool) -> Op {
    match (kind, sf) {
        (0, true) => Op::Lsl64,
        (1, true) => Op::Lsr64,
        (2, true) => Op::Asr64,
        (3, true) => Op::Ror64,
        (0, false) => Op::Lsl32,
        (1, false) => Op::Lsr32,
        (2, false) => Op::Asr32,
        _ => Op::Ror32,
    }
}

pub(super) fn shifted(e: Expr, kind: u32, amount: u32, sf: bool) -> Expr {
    if amount == 0 {
        e
    } else {
        op2(shift_op(kind, sf), e, c(amount as u64))
    }
}

pub(super) fn extended(e: Expr, option: u32, shift: u32) -> Expr {
    let e = match option {
        0 => op1(Op::Zext8, e),
        1 => op1(Op::Zext16, e),
        2 => op1(Op::Zext32, e),
        4 => op1(Op::Sext8, e),
        5 => op1(Op::Sext16, e),
        6 => op1(Op::Sext32, e),
        _ => e,
    };
    if shift == 0 {
        e
    } else {
        op2(Op::Lsl64, e, c(shift as u64))
    }
}

pub(super) fn add_flags(sf: bool, a: Expr, b: Expr, carry: Expr) -> Expr {
    op3(
        if sf { Op::FlagsAdd64 } else { Op::FlagsAdd32 },
        a,
        b,
        carry,
    )
}

pub(super) fn logic_flags(sf: bool, r: Expr) -> Expr {
    op1(
        if sf {
            Op::FlagsLogic64
        } else {
            Op::FlagsLogic32
        },
        r,
    )
}

pub(super) fn addsub(
    sf: bool,
    sub: bool,
    set_flags: bool,
    a: Expr,
    b: Expr,
    rd: u32,
    dest_sp: bool,
) -> Vec<Stmt> {
    let mut out = vec![Stmt::Let(0, a), Stmt::Let(1, b)];
    let res = width(op2(if sub { Op::Sub } else { Op::Add }, t(0), t(1)), sf);
    if set_flags {
        let (b2, carry) = if sub {
            (op1(Op::Not, t(1)), c(1))
        } else {
            (t(1), c(0))
        };
        out.push(Stmt::SetNzcv(add_flags(sf, t(0), b2, carry)));
    }
    if dest_sp && !set_flags {
        wsp(&mut out, rd, res)
    } else {
        wz(&mut out, rd, res)
    }
    out
}
