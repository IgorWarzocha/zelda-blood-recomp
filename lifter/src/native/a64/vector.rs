// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
use super::bits::sext;
use super::common::*;
use super::ir::*;
use super::ops::Op;
pub(super) fn load_v(out: &mut Vec<Stmt>, rt: u32, bytes: u8, addr: Expr) {
    if bytes == 16 {
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: false,
            value: load(8, addr.clone()),
        });
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: true,
            value: load(8, op2(Op::Add, addr, c(8))),
        });
    } else {
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: false,
            value: load(bytes, addr),
        });
        out.push(Stmt::SetV {
            reg: rt as u8,
            hi: true,
            value: c(0),
        });
    }
}

pub(super) fn store_v(out: &mut Vec<Stmt>, rt: u32, bytes: u8, addr: Expr) {
    if bytes == 16 {
        out.push(Stmt::Store {
            size: 8,
            addr: addr.clone(),
            value: vlo(rt),
        });
        out.push(Stmt::Store {
            size: 8,
            addr: op2(Op::Add, addr, c(8)),
            value: vhi(rt),
        });
    } else {
        out.push(Stmt::Store {
            size: bytes,
            addr,
            value: vlo(rt),
        });
    }
}

pub(super) fn load_store_simd(pc: u64, w: u32) -> Option<Vec<Stmt>> {
    let rt = field(w, 0, 5);
    let rn = field(w, 5, 5);
    let size = field(w, 30, 2);

    if field(w, 24, 6) == 0b011100 {
        if size == 3 {
            return None;
        }
        let bytes = 4u8 << size;
        let addr = pc.wrapping_add(sext((field(w, 5, 19) as u64) << 2, 21));
        let mut out = Vec::new();
        load_v(&mut out, rt, bytes, c(addr));
        return Some(out);
    }

    if field(w, 27, 3) == 0b101 {
        let opc = field(w, 30, 2);
        if opc == 3 {
            return None;
        }
        let bytes = 4u8 << opc;
        let idx = field(w, 23, 2);
        let l = field(w, 22, 1) == 1;
        let rt2 = field(w, 10, 5);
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
            load_v(&mut out, rt, bytes, t(0));
            load_v(&mut out, rt2, bytes, second);
        } else {
            store_v(&mut out, rt, bytes, t(0));
            store_v(&mut out, rt2, bytes, second);
        }
        if let Some(wb) = writeback {
            wsp(&mut out, rn, wb);
        }
        return Some(out);
    }

    let opc = field(w, 22, 2);
    let is_load = opc & 1 == 1;
    let bytes = match (size, opc >> 1) {
        (s, 0) => 1u8 << s,
        (0, 1) => 16,
        _ => return None,
    };
    let shift = bytes.trailing_zeros();
    let (addr, writeback) = if field(w, 24, 6) == 0b111101 {
        (
            op2(Op::Add, rsp(rn), c((field(w, 10, 12) as u64) << shift)),
            None,
        )
    } else if field(w, 24, 6) == 0b111100 && field(w, 21, 1) == 0 {
        let imm = sext(field(w, 12, 9) as u64, 9);
        let base = rsp(rn);
        let with_imm = op2(Op::Add, base.clone(), c(imm));
        match field(w, 10, 2) {
            1 => (base, Some(with_imm)),
            3 => (with_imm.clone(), Some(with_imm)),
            0 => (with_imm, None),
            _ => return None,
        }
    } else if field(w, 24, 6) == 0b111100 && field(w, 10, 2) == 0b10 {
        let option = field(w, 13, 3);
        if option & 0b010 == 0 {
            return None;
        }
        let s = if field(w, 12, 1) == 1 { shift } else { 0 };
        (
            op2(Op::Add, rsp(rn), extended(rz(field(w, 16, 5)), option, s)),
            None,
        )
    } else {
        return None;
    };
    let mut out = vec![Stmt::Let(0, addr)];
    if is_load {
        load_v(&mut out, rt, bytes, t(0));
    } else {
        store_v(&mut out, rt, bytes, t(0));
    }
    if let Some(wb) = writeback {
        wsp(&mut out, rn, wb);
    }
    Some(out)
}
