//! Value-only copies, fixed lane routing and register transfers.
use super::{common::*, ir::*, ops::Op};
use crate::runtime::{
    float,
    vector_copy::{Kind, decode},
};

pub(in crate::native) fn lift(pc: u64, word: u32) -> Option<Insn> {
    let stmts = if word & 0x5e00_0000 == 0x1e00_0000 {
        scalar_float(word)?
    } else {
        advsimd(word, decode(word)?)?
    };
    Some(Insn {
        addr: pc,
        word,
        stmts,
    })
}

fn output(d: u32, lo: Expr, hi: Expr) -> Vec<Stmt> {
    vec![
        Stmt::SetV {
            reg: d as u8,
            hi: false,
            value: lo,
        },
        Stmt::SetV {
            reg: d as u8,
            hi: true,
            value: hi,
        },
    ]
}

fn extract(n: u32, size: u32, lane: u32) -> Expr {
    let shift = lane * size;
    let reg = if shift < 64 { vlo(n) } else { vhi(n) };
    let value = if shift % 64 == 0 {
        reg
    } else {
        op2(Op::Lsr64, reg, c((shift % 64).into()))
    };
    narrow(value, size)
}

fn narrow(e: Expr, size: u32) -> Expr {
    let op = match size {
        8 => Op::Zext8,
        16 => Op::Zext16,
        32 => Op::Zext32,
        _ => return e,
    };
    op1(op, e)
}

fn scalar_float(w: u32) -> Option<Vec<Stmt>> {
    let d = field(w, 0, 5);
    let n = field(w, 5, 5);
    let wide = field(w, 22, 1) != 0;
    let a = width(vlo(n), wide);
    let sign = if wide { 1 << 63 } else { 1 << 31 };
    let lo = match float::decode(w)? {
        float::Kind::Move => a,
        float::Kind::Abs => op2(Op::And, a, c(!sign)),
        float::Kind::Neg => op2(Op::Xor, a, c(sign)),
        float::Kind::MoveImmediate => c(crate::simd::vfp_expand_imm(
            field(w, 13, 8),
            if wide { 64 } else { 32 },
        )),
        float::Kind::Select => {
            let cc = field(w, 12, 4);
            if cc >= 14 {
                a
            } else {
                op3(
                    Op::Select,
                    op2(Op::Cond, Expr::Nzcv, c(cc.into())),
                    a,
                    width(vlo(field(w, 16, 5)), wide),
                )
            }
        }
        _ => return None,
    };
    Some(output(d, lo, c(0)))
}

fn advsimd(w: u32, kind: Kind) -> Option<Vec<Stmt>> {
    let q = field(w, 30, 1) != 0;
    let d = field(w, 0, 5);
    let n = field(w, 5, 5);
    let m = field(w, 16, 5);
    let imm4 = field(w, 11, 4);
    if matches!(kind, Kind::Permute | Kind::Extract) {
        let bytes = if q { 16 } else { 8 };
        let mask = if matches!(kind, Kind::Extract) {
            std::array::from_fn(|i| {
                let byte = i as u32 + imm4;
                (if byte < bytes {
                    byte
                } else {
                    16 + byte - bytes
                }) as u8
            })
        } else {
            permute_mask(bytes, field(w, 22, 2), field(w, 12, 3))
        };
        let mut out = vec![Stmt::VectorShuffle {
            sources: [n as u8, m as u8],
            mask,
            wide: q,
        }];
        out.push(Stmt::SetPackedV {
            reg: d as u8,
            upper: false,
        });
        return Some(out);
    }
    if matches!(kind, Kind::Table) {
        let mut out = vec![Stmt::VectorTable {
            first: n as u8,
            count: field(w, 13, 2) as u8 + 1,
            indices: m as u8,
            keep: (field(w, 12, 1) != 0).then_some(d as u8),
            wide: q,
        }];
        out.push(Stmt::SetPackedV {
            reg: d as u8,
            upper: false,
        });
        return Some(out);
    }
    let sz = m.trailing_zeros();
    let size = 8 << sz;
    let lane = m >> (sz + 1);
    let src = extract(n, size, lane);
    Some(match kind {
        Kind::ScalarDup => output(d, src, c(0)),
        Kind::Dup | Kind::DupGeneral => {
            let src = if matches!(kind, Kind::DupGeneral) {
                narrow(rz(n), size)
            } else {
                src
            };
            let repeat = if size == 64 {
                1
            } else {
                u64::MAX / ((1u64 << size) - 1)
            };
            let mut out = vec![Stmt::Let(0, op2(Op::Mul, src, c(repeat)))];
            out.extend(output(d, t(0), if q { t(0) } else { c(0) }));
            out
        }
        Kind::Smov | Kind::Umov => {
            let val = if matches!(kind, Kind::Smov) {
                op1([Op::Sext8, Op::Sext16, Op::Sext32][sz as usize], src)
            } else {
                src
            };
            let mut out = Vec::new();
            wz(&mut out, d, width(val, q));
            out
        }
        Kind::Insert => vec![Stmt::VectorLaneCopy {
            dst: d as u8,
            d_index: lane as u8,
            src: n as u8,
            s_index: (imm4 >> sz) as u8,
            size: sz as u8,
        }],
        Kind::InsertGeneral => {
            let src = narrow(rz(n), size);
            let shift = size * lane;
            let hi = shift >= 64;
            let shift = shift % 64;
            let value = if size == 64 {
                src
            } else {
                let mask = ((1u64 << size) - 1) << shift;
                let old = if hi { vhi(d) } else { vlo(d) };
                op2(
                    Op::Or,
                    op2(Op::And, old, c(!mask)),
                    op2(Op::Lsl64, src, c(shift.into())),
                )
            };
            vec![Stmt::SetV {
                reg: d as u8,
                hi,
                value,
            }]
        }
        _ => unreachable!(),
    })
}

fn permute_mask(bytes: u32, sz: u32, op: u32) -> [u8; 16] {
    let lane_bytes = 1 << sz;
    let count = bytes >> sz;
    let part = op >> 2;
    std::array::from_fn(|byte| {
        // Upper bytes of a 64-bit result are cleared explicitly at writeback.
        let lane = ((byte as u32) >> sz) % count;
        let (from_m, index) = match op & 3 {
            1 => {
                let j = lane * 2 + part;
                (j >= count, j % count)
            }
            2 => (lane & 1 != 0, (lane & !1) + part),
            _ => (lane & 1 != 0, part * count / 2 + lane / 2),
        };
        (16 * u32::from(from_m) + index * lane_bytes + byte as u32 % lane_bytes) as u8
    })
}

// Bit-preserving GPR/scalar-vector transfers, without host FP operations.
pub(super) fn fmov(w: u32) -> Option<Vec<Stmt>> {
    // Reject numeric conversions, fixed-point forms and reserved encodings.
    if w & 0x7f20_fc00 != 0x1e20_0000 {
        return None;
    }
    let opcode = field(w, 16, 3);
    if !matches!(opcode, 6 | 7) {
        return None;
    }
    let sf = field(w, 31, 1) != 0;
    let high = match (sf, field(w, 22, 2), field(w, 19, 2)) {
        (false, 0, 0) | (true, 1, 0) => false,
        (true, 2, 1) => true,
        _ => return None,
    };
    let source = field(w, 5, 5);
    let destination = field(w, 0, 5);
    let mut out = Vec::new();
    if opcode == 6 {
        // GPR 31 is ZR, while vector 31 is an ordinary vector register.
        let value = if high { vhi(source) } else { vlo(source) };
        wz(&mut out, destination, width(value, sf));
    } else {
        out.push(Stmt::SetV {
            reg: destination as u8,
            hi: high,
            value: width(rz(source), sf),
        });
        if !high {
            // Scalar writes clear the rest of V; a D[1] write preserves D[0].
            out.push(Stmt::SetV {
                reg: destination as u8,
                hi: true,
                value: c(0),
            });
        }
    }
    Some(out)
}
