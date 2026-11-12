// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
use super::common::*;
use super::ir::*;
use super::ops::Op;
pub(super) fn dp_reg(w: u32) -> Option<Vec<Stmt>> {
    let sf = w >> 31 == 1;
    let rd = field(w, 0, 5);
    let rn = field(w, 5, 5);
    let rm = field(w, 16, 5);
    let mut out = Vec::new();

    match field(w, 24, 5) {
        0b01010 => {
            let imm6 = field(w, 10, 6);
            if !sf && imm6 >= 32 {
                return None;
            }
            let mut b = shifted(rz(rm), field(w, 22, 2), imm6, sf);
            if field(w, 21, 1) == 1 {
                b = op1(Op::Not, b);
            }
            let opc = field(w, 29, 2);
            let o = [Op::And, Op::Or, Op::Xor, Op::And][opc as usize];
            out.push(Stmt::Let(0, width(op2(o, rz(rn), b), sf)));
            if opc == 3 {
                out.push(Stmt::SetNzcv(logic_flags(sf, t(0))));
            }
            wz(&mut out, rd, t(0));
            return Some(out);
        }
        0b01011 => {
            let sub = field(w, 30, 1) == 1;
            let s = field(w, 29, 1) == 1;
            if field(w, 21, 1) == 0 {
                let kind = field(w, 22, 2);
                let imm6 = field(w, 10, 6);
                if kind == 3 || (!sf && imm6 >= 32) {
                    return None;
                }
                return Some(addsub(
                    sf,
                    sub,
                    s,
                    rz(rn),
                    shifted(rz(rm), kind, imm6, sf),
                    rd,
                    false,
                ));
            }
            let imm3 = field(w, 10, 3);
            if field(w, 22, 2) != 0 || imm3 > 4 {
                return None;
            }
            let b = extended(rz(rm), field(w, 13, 3), imm3);
            return Some(addsub(sf, sub, s, rsp(rn), b, rd, true));
        }
        0b11011 => {
            if field(w, 29, 2) != 0 {
                return None;
            }
            let o0 = field(w, 15, 1) == 1;
            let ra = rz(field(w, 10, 5));
            let (a, b) = (rz(rn), rz(rm));
            let value = match (field(w, 21, 3), o0, sf) {
                (0b000, _, _) => {
                    let prod = op2(Op::Mul, a, b);
                    width(op2(if o0 { Op::Sub } else { Op::Add }, ra, prod), sf)
                }
                (0b001, _, true) => {
                    let prod = op2(Op::Mul, op1(Op::Sext32, a), op1(Op::Sext32, b));
                    op2(if o0 { Op::Sub } else { Op::Add }, ra, prod)
                }
                (0b101, _, true) => {
                    let prod = op2(Op::Mul, op1(Op::Zext32, a), op1(Op::Zext32, b));
                    op2(if o0 { Op::Sub } else { Op::Add }, ra, prod)
                }
                (0b010, false, true) => op2(Op::Smulh, a, b),
                (0b110, false, true) => op2(Op::Umulh, a, b),
                _ => return None,
            };
            wz(&mut out, rd, value);
            return Some(out);
        }
        _ => {}
    }

    match field(w, 21, 8) {
        0b1101_0000 => {
            if field(w, 10, 6) != 0 {
                return None;
            }
            let sub = field(w, 30, 1) == 1;
            let s = field(w, 29, 1) == 1;
            out.push(Stmt::Let(0, rz(rn)));
            out.push(Stmt::Let(
                1,
                if sub { op1(Op::Not, rz(rm)) } else { rz(rm) },
            ));
            out.push(Stmt::Let(2, op1(Op::Carry, Expr::Nzcv)));
            if s {
                out.push(Stmt::SetNzcv(add_flags(sf, t(0), t(1), t(2))));
            }
            wz(
                &mut out,
                rd,
                width(op2(Op::Add, op2(Op::Add, t(0), t(1)), t(2)), sf),
            );
            Some(out)
        }
        0b1101_0010 => {
            if field(w, 29, 1) != 1 || field(w, 10, 1) != 0 || field(w, 4, 1) != 0 {
                return None;
            }
            let sub = field(w, 30, 1) == 1;
            let b = if field(w, 11, 1) == 1 {
                c(rm as u64)
            } else {
                rz(rm)
            };
            let (b, carry) = if sub {
                (op1(Op::Not, b), c(1))
            } else {
                (b, c(0))
            };
            let cc = field(w, 12, 4) as u64;
            let fallback = c((field(w, 0, 4) as u64) << 28);
            let flags = add_flags(sf, rz(rn), b, carry);
            out.push(Stmt::SetNzcv(op3(
                Op::Select,
                op2(Op::Cond, Expr::Nzcv, c(cc)),
                flags,
                fallback,
            )));
            Some(out)
        }
        0b1101_0100 => {
            let op2bits = field(w, 10, 2);
            if field(w, 29, 1) != 0 || op2bits > 1 {
                return None;
            }
            let b = rz(rm);
            let b = match (field(w, 30, 1), op2bits) {
                (0, 0) => b,
                (0, _) => op2(Op::Add, b, c(1)),
                (_, 0) => op1(Op::Not, b),
                _ => op2(Op::Sub, c(0), b),
            };
            let cc = c(field(w, 12, 4) as u64);
            wz(
                &mut out,
                rd,
                width(
                    op3(Op::Select, op2(Op::Cond, Expr::Nzcv, cc), rz(rn), b),
                    sf,
                ),
            );
            Some(out)
        }
        0b1101_0110 => {
            if field(w, 29, 1) != 0 {
                return None;
            }
            let opcode = field(w, 10, 6);
            let value = if field(w, 30, 1) == 0 {
                let o = match (opcode, sf) {
                    (2, true) => Op::Udiv64,
                    (2, false) => Op::Udiv32,
                    (3, true) => Op::Sdiv64,
                    (3, false) => Op::Sdiv32,
                    (8..=11, _) => shift_op(opcode - 8, sf),
                    (0x10..=0x17, _) if (opcode & 3 == 3) == sf => {
                        let o = if opcode & 4 == 0 {
                            Op::Crc32
                        } else {
                            Op::Crc32c
                        };
                        wz(&mut out, rd, op3(o, rz(rn), rz(rm), c((opcode & 3) as u64)));
                        return Some(out);
                    }
                    _ => return None,
                };
                op2(o, rz(rn), rz(rm))
            } else {
                if rm != 0 {
                    return None;
                }
                let o = match (opcode, sf) {
                    (0, true) => Op::Rbit64,
                    (0, false) => Op::Rbit32,
                    (1, true) => Op::Rev16x4,
                    (1, false) => Op::Rev16x2,
                    (2, true) => Op::Rev32x2,
                    (2, false) => Op::Rev32,
                    (3, true) => Op::Rev64,
                    (4, true) => Op::Clz64,
                    (4, false) => Op::Clz32,
                    (5, true) => Op::Cls64,
                    (5, false) => Op::Cls32,
                    _ => return None,
                };
                op1(o, rz(rn))
            };
            wz(&mut out, rd, value);
            Some(out)
        }
        _ => None,
    }
}
