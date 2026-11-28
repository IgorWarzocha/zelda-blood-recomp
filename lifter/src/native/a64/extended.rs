//! Typed direct lowerings used by the complete-entry Rust route.
use super::{common::*, ir::*, ops::Op};
use cranelift_codegen::ir::AtomicRmwOp;

pub(in crate::native) fn lift(pc: u64, w: u32) -> Option<Insn> {
    let stmts = lse(w)
        .or_else(|| zero_pair(pc, w))
        .or_else(|| tag_store(w))
        .or_else(|| simd_immediate(w))
        .or_else(|| system(w))?;
    Some(Insn {
        addr: pc,
        word: w,
        stmts,
    })
}

fn lse(w: u32) -> Option<Vec<Stmt>> {
    if w & 0x3f20_0c00 != 0x3820_0000 {
        return None;
    }
    let size = 1 << field(w, 30, 2);
    let rt = field(w, 0, 5);
    let rs = field(w, 16, 5);
    let addr = Box::new(rsp(field(w, 5, 5)));
    let op = field(w, 12, 4);
    let access = if op == 12 && rs == 31 && field(w, 22, 2) == 2 {
        Expr::AtomicLoad { size, addr } // LDAPR; x86 load is at least acquire.
    } else {
        use AtomicRmwOp::*;
        let op = [Add, And, Xor, Or, Smax, Smin, Umax, Umin, Xchg].get(op as usize)?;
        let value = if *op == And {
            op1(Op::Not, rz(rs))
        } else {
            rz(rs)
        };
        Expr::AtomicRmw {
            size,
            op: *op,
            addr,
            value: Box::new(value),
        }
    };
    let mut out = vec![Stmt::Let(0, access)];
    wz(&mut out, rt, t(0));
    Some(out)
}

fn simd_immediate(w: u32) -> Option<Vec<Stmt>> {
    if w & 0x9ff8_0c00 != 0x0f00_0400 {
        return None;
    }
    let q = field(w, 30, 1);
    let op = field(w, 29, 1);
    let mode = field(w, 12, 4);
    if mode == 15 && q == 0 && op != 0 {
        return None;
    }
    let d = field(w, 0, 5);
    let imm8 = field(w, 16, 3) << 5 | field(w, 5, 5);
    let imm = crate::bits::simd_expand_imm(op, mode, imm8);
    let half = |hi| {
        let src = if hi { vhi(d) } else { vlo(d) };
        if mode < 12 && mode & 1 != 0 {
            if op == 0 {
                op2(Op::Or, src, c(imm))
            } else {
                op2(Op::And, src, c(!imm))
            }
        } else if op != 0 && mode < 14 {
            c(!imm)
        } else {
            c(imm)
        }
    };
    Some(vec![
        Stmt::SetV {
            reg: d as u8,
            hi: false,
            value: half(false),
        },
        Stmt::SetV {
            reg: d as u8,
            hi: true,
            value: if q == 0 { c(0) } else { half(true) },
        },
    ])
}

fn system(w: u32) -> Option<Vec<Stmt>> {
    let reg = field(w, 0, 5);
    if w & 0xffff_0000 == 0xdac1_0000 && field(w, 10, 6) <= 17 {
        // The runtime and guest share unsigned pointers; PAC/AUT/XPAC using a
        // GPR preserve that representation just like their HINT-space forms.
        return Some(Vec::new());
    }
    if w & 0xffe0_fc00 == 0x9ac0_3000 {
        let mut out = vec![Stmt::Service {
            kind: Service::Pacga,
            args: vec![rz(field(w, 5, 5)), rsp(field(w, 16, 5))],
            result: Some(0),
        }];
        wz(&mut out, reg, t(0));
        return Some(out);
    }
    if w & 0xffff_f01f == 0xd503_201f {
        // Hints may have no effect in this continuation model.
        return Some(Vec::new());
    }
    if w & 0xffff_f01f == 0xd503_301f {
        return Some(vec![if field(w, 5, 3) == 2 {
            Stmt::ClearExclusive
        } else {
            Stmt::Fence
        }]);
    }
    if w & 0xfff8_0000 == 0xd508_0000 {
        if w & !31 == 0xd50b_7420 {
            // Text is immutable after checked image patches. DC ZVA still
            // performs every data write and may fault.
            return super::branch::branch_sys(0, w);
        }
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    match w & !31 {
        0xd53b_e040 | 0xd53b_e020 | 0xd53b_e000 => {
            out.push(Stmt::Service {
                kind: if w & !31 == 0xd53b_e000 {
                    Service::TickHz
                } else {
                    Service::Ticks
                },
                args: Vec::new(),
                result: Some(0),
            });
            wz(&mut out, reg, t(0));
        }
        0xd53b_4400 => wz(&mut out, reg, Expr::SysReg(SysReg::Fpcr)),
        0xd53b_4420 => wz(&mut out, reg, Expr::SysReg(SysReg::Fpsr)),
        0xd53b_00e0 => wz(&mut out, reg, c(4)),
        0xd53b_0020 => wz(&mut out, reg, c(0x8444_c004)),
        0xd51b_4400 => {
            out.push(Stmt::SetSysReg(
                SysReg::Fpcr,
                op2(Op::And, rz(reg), c(0x07c0_0000)),
            ));
            out.push(Stmt::Service {
                kind: Service::FpcrSync,
                args: Vec::new(),
                result: None,
            });
        }
        0xd51b_4420 => out.push(Stmt::SetSysReg(
            SysReg::Fpsr,
            op2(Op::And, rz(reg), c(0xf800_009f)),
        )),
        _ => return None,
    }
    Some(out)
}

fn zero_pair(pc: u64, w: u32) -> Option<Vec<Stmt>> {
    if w & 0xfe40_7c1f != 0xa800_7c1f || field(w, 5, 5) == 31 {
        return None;
    }
    let mut out = super::lift(pc, w)?.stmts;
    let first = out.iter().position(|s| matches!(s, Stmt::Store { .. }))?;
    out.splice(first..first + 2, [Stmt::ZeroPair(t(0))]);
    Some(out)
}

fn tag_store(w: u32) -> Option<Vec<Stmt>> {
    if w & 0xffe0_0000 != 0xd920_0000 || field(w, 10, 2) == 0 {
        return None;
    }
    // The established direct-address runtime has no allocation-tag plane.
    // STG therefore retains its address writeback, not a data-memory write.
    let mut out = Vec::new();
    if field(w, 10, 2) != 2 {
        let rn = field(w, 5, 5);
        let off = super::bits::sext(u64::from(field(w, 12, 9)), 9) << 4;
        wsp(&mut out, rn, op2(Op::Add, rsp(rn), c(off)));
    }
    Some(out)
}
