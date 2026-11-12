// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
use super::bits::sext;
use super::common::*;
use super::ir::*;
use super::ops::Op;
enum Access {
    Store,
    Load,
    LoadSigned64,
    LoadSigned32,
    Prefetch,
}

fn access(size: u32, opc: u32) -> Option<Access> {
    Some(match opc {
        0 => Access::Store,
        1 => Access::Load,
        2 if size == 3 => Access::Prefetch,
        2 => Access::LoadSigned64,
        3 if size < 2 => Access::LoadSigned32,
        _ => return None,
    })
}

fn sign_extend_op(bytes: u8) -> Op {
    match bytes {
        1 => Op::Sext8,
        2 => Op::Sext16,
        _ => Op::Sext32,
    }
}

fn loaded(kind: &Access, bytes: u8, addr: Expr) -> Expr {
    let raw = load(bytes, addr);
    match kind {
        Access::LoadSigned64 => op1(sign_extend_op(bytes), raw),
        Access::LoadSigned32 => op1(Op::Zext32, op1(sign_extend_op(bytes), raw)),
        _ => raw,
    }
}

fn single(
    kind: Access,
    bytes: u8,
    rt: u32,
    rn: u32,
    addr: Expr,
    writeback: Option<Expr>,
) -> Vec<Stmt> {
    let mut out = vec![Stmt::Let(0, addr)];
    match kind {
        Access::Prefetch => {}
        Access::Store => {
            out.push(Stmt::Let(1, rz(rt)));
            out.push(Stmt::Store {
                size: bytes,
                addr: t(0),
                value: t(1),
            });
        }
        ref k => out.push(Stmt::Let(1, loaded(k, bytes, t(0)))),
    }
    if let Some(wb) = writeback {
        wsp(&mut out, rn, wb);
    }
    if !matches!(kind, Access::Store | Access::Prefetch) {
        wz(&mut out, rt, t(1));
    }
    out
}

pub(super) fn load_store(pc: u64, w: u32) -> Option<Vec<Stmt>> {
    if field(w, 26, 1) == 1 {
        return super::vector::load_store_simd(pc, w);
    }
    let rt = field(w, 0, 5);
    let rn = field(w, 5, 5);
    let size = field(w, 30, 2);
    let bytes = 1u8 << size;

    if field(w, 24, 6) == 0b001000 {
        let (o2, l, o1) = (field(w, 23, 1), field(w, 22, 1), field(w, 21, 1));
        let rs = field(w, 16, 5) as u8;
        let rt2 = field(w, 10, 5);
        let mut out = vec![Stmt::Let(0, rsp(rn))];
        match (o2, o1) {
            (0, 0) => {
                if l == 1 {
                    out.push(Stmt::Let(1, load(bytes, t(0))));
                    out.push(Stmt::Monitor {
                        addr: t(0),
                        lo: t(1),
                        hi: c(0),
                    });
                    wz(&mut out, rt, t(1));
                } else {
                    out.push(Stmt::StoreExclusive {
                        size: bytes,
                        addr: t(0),
                        lo: rz(rt),
                        hi: c(0),
                        status: rs,
                    });
                }
            }
            (1, 0) => {
                if l == 1 {
                    out.push(Stmt::Let(1, load(bytes, t(0))));
                    wz(&mut out, rt, t(1));
                } else {
                    out.push(Stmt::Store {
                        size: bytes,
                        addr: t(0),
                        value: rz(rt),
                    });
                    out.push(Stmt::Fence);
                }
            }
            (0, 1) if size == 2 => {
                if l == 1 {
                    out.push(Stmt::Let(1, load(8, t(0))));
                    out.push(Stmt::Monitor {
                        addr: t(0),
                        lo: t(1),
                        hi: c(0),
                    });
                    wz(&mut out, rt, op1(Op::Zext32, t(1)));
                    wz(&mut out, rt2, op2(Op::Lsr64, t(1), c(32)));
                } else {
                    let pair = op2(
                        Op::Or,
                        op1(Op::Zext32, rz(rt)),
                        op2(Op::Lsl64, rz(rt2), c(32)),
                    );
                    out.push(Stmt::StoreExclusive {
                        size: 8,
                        addr: t(0),
                        lo: pair,
                        hi: c(0),
                        status: rs,
                    });
                }
            }
            (0, 1) if size == 3 => {
                if l == 1 {
                    out.push(Stmt::Let(1, load(8, t(0))));
                    out.push(Stmt::Let(2, load(8, op2(Op::Add, t(0), c(8)))));
                    out.push(Stmt::Monitor {
                        addr: t(0),
                        lo: t(1),
                        hi: t(2),
                    });
                    wz(&mut out, rt, t(1));
                    wz(&mut out, rt2, t(2));
                } else {
                    out.push(Stmt::StoreExclusive {
                        size: 16,
                        addr: t(0),
                        lo: rz(rt),
                        hi: rz(rt2),
                        status: rs,
                    });
                }
            }
            _ => return None,
        }
        return Some(out);
    }

    if field(w, 24, 6) == 0b011000 {
        let addr = pc.wrapping_add(sext((field(w, 5, 19) as u64) << 2, 21));
        let mut out = Vec::new();
        let value = match size {
            0 => load(4, c(addr)),
            1 => load(8, c(addr)),
            2 => op1(Op::Sext32, load(4, c(addr))),
            _ => return Some(out),
        };
        wz(&mut out, rt, value);
        return Some(out);
    }

    if field(w, 27, 3) == 0b101 {
        let idx = field(w, 23, 2);
        let l = field(w, 22, 1) == 1;
        let opc = field(w, 30, 2);
        let rt2 = field(w, 10, 5);
        let (bytes, signed) = match (opc, l) {
            (0, _) => (4u8, false),
            (1, true) => (4u8, true),
            (2, _) => (8u8, false),
            _ => return None,
        };
        let offset = sext(field(w, 15, 7) as u64, 7).wrapping_mul(bytes as u64);
        let base = rsp(rn);
        let addr = if idx == 1 {
            base.clone()
        } else {
            op2(Op::Add, base.clone(), c(offset))
        };
        let writeback = matches!(idx, 1 | 3).then(|| op2(Op::Add, base, c(offset)));
        let second = op2(Op::Add, t(0), c(bytes as u64));
        let mut out = vec![Stmt::Let(0, addr)];
        if l {
            let get = |a: Expr| {
                if signed {
                    op1(Op::Sext32, load(4, a))
                } else {
                    load(bytes, a)
                }
            };
            out.push(Stmt::Let(1, get(t(0))));
            out.push(Stmt::Let(2, get(second)));
            if let Some(wb) = writeback {
                wsp(&mut out, rn, wb);
            }
            wz(&mut out, rt, t(1));
            wz(&mut out, rt2, t(2));
        } else {
            out.push(Stmt::Let(1, rz(rt)));
            out.push(Stmt::Let(2, rz(rt2)));
            out.push(Stmt::Store {
                size: bytes,
                addr: t(0),
                value: t(1),
            });
            out.push(Stmt::Store {
                size: bytes,
                addr: second,
                value: t(2),
            });
            if let Some(wb) = writeback {
                wsp(&mut out, rn, wb);
            }
        }
        return Some(out);
    }

    let opc = field(w, 22, 2);

    if field(w, 24, 6) == 0b111001 {
        let kind = access(size, opc)?;
        let offset = (field(w, 10, 12) as u64) << size;
        return Some(single(
            kind,
            bytes,
            rt,
            rn,
            op2(Op::Add, rsp(rn), c(offset)),
            None,
        ));
    }

    if field(w, 24, 6) == 0b111000 {
        let kind = access(size, opc)?;
        if field(w, 21, 1) == 0 {
            let imm = sext(field(w, 12, 9) as u64, 9);
            let base = rsp(rn);
            let with_imm = op2(Op::Add, base.clone(), c(imm));
            let (addr, writeback) = match field(w, 10, 2) {
                1 => (base, Some(with_imm)),
                3 => (with_imm.clone(), Some(with_imm)),
                _ => (with_imm, None),
            };
            return Some(single(kind, bytes, rt, rn, addr, writeback));
        }
        if field(w, 10, 2) == 0b10 {
            let option = field(w, 13, 3);
            if option & 0b010 == 0 {
                return None;
            }
            let shift = if field(w, 12, 1) == 1 { size } else { 0 };
            let offset = extended(rz(field(w, 16, 5)), option, shift);
            return Some(single(
                kind,
                bytes,
                rt,
                rn,
                op2(Op::Add, rsp(rn), offset),
                None,
            ));
        }
        return None;
    }
    None
}
