// Adapted from Kirikae 304a1093114f9ddbe268897e2ddb5576676d9b11.
// Copyright (c) 2026 The Kirikae authors. MIT; see ../../../LICENSE-Kirikae.
use super::bits::sext;
use super::common::*;
use super::ir::*;
use super::ops::Op;
pub(super) fn sysreg(w: u32) -> Option<SysReg> {
    Some(match (w | (1 << 21)) & !0x1f {
        0xD53B_D040 => SysReg::TpidrEl0,
        0xD53B_D060 => SysReg::TpidrroEl0,
        0xD53B_E040 => SysReg::CntvctEl0,
        0xD53B_E020 => SysReg::CntpctEl0,
        0xD53B_E000 => SysReg::CntfrqEl0,
        0xD53B_4400 => SysReg::Fpcr,
        0xD53B_4420 => SysReg::Fpsr,
        0xD53B_00E0 => SysReg::DczidEl0,
        0xD53B_0020 => SysReg::CtrEl0,
        _ => return None,
    })
}

pub(super) fn branch_sys(pc: u64, w: u32) -> Option<Vec<Stmt>> {
    let mut out = Vec::new();

    if field(w, 26, 5) == 0b00101 {
        let target = pc.wrapping_add(sext((field(w, 0, 26) as u64) << 2, 28));
        if w >> 31 == 1 {
            out.push(Stmt::SetReg(30, c(pc + 4)));
            out.push(Stmt::Call(target));
        } else {
            out.push(Stmt::Jump(target));
        }
        return Some(out);
    }
    if field(w, 25, 6) == 0b011010 {
        let sf = w >> 31 == 1;
        let target = pc.wrapping_add(sext((field(w, 5, 19) as u64) << 2, 21));
        let value = width(rz(field(w, 0, 5)), sf);
        let o = if field(w, 24, 1) == 1 { Op::Ne } else { Op::Eq };
        out.push(Stmt::JumpIf(op2(o, value, c(0)), target));
        return Some(out);
    }
    if field(w, 25, 6) == 0b011011 {
        let bit = (field(w, 31, 1) << 5) | field(w, 19, 5);
        let target = pc.wrapping_add(sext((field(w, 5, 14) as u64) << 2, 16));
        let tested = op2(Op::Bit, rz(field(w, 0, 5)), c(bit as u64));
        let cond = if field(w, 24, 1) == 1 {
            tested
        } else {
            op2(Op::Eq, tested, c(0))
        };
        out.push(Stmt::JumpIf(cond, target));
        return Some(out);
    }
    if w & 0xFF00_0010 == 0x5400_0000 {
        let target = pc.wrapping_add(sext((field(w, 5, 19) as u64) << 2, 21));
        let cc = field(w, 0, 4);
        if cc >= 14 {
            out.push(Stmt::Jump(target));
        } else {
            out.push(Stmt::JumpIf(
                op2(Op::Cond, Expr::Nzcv, c(cc as u64)),
                target,
            ));
        }
        return Some(out);
    }
    if w & 0xFFE0_001F == 0xD400_0001 {
        out.push(Stmt::Svc(field(w, 5, 16) as u16));
        return Some(out);
    }
    let rn = field(w, 5, 5);
    match w & 0xFFFF_FC1F {
        0xD61F_0000 => {
            out.push(Stmt::JumpIndirect(rz(rn)));
            return Some(out);
        }
        0xD63F_0000 => {
            out.push(Stmt::Let(0, rz(rn)));
            out.push(Stmt::SetReg(30, c(pc + 4)));
            out.push(Stmt::CallIndirect(t(0)));
            return Some(out);
        }
        0xD65F_0000 => {
            out.push(Stmt::Return(rz(rn)));
            return Some(out);
        }
        _ => {}
    }
    if let Some(branch) = super::pointer_auth::branch(pc, w) {
        return Some(branch);
    }
    if w & 0xFFFF_F01F == 0xD503_201F {
        return Some(out);
    }
    if w & 0xFFFF_F01F == 0xD503_301F {
        let (crm, op2) = (field(w, 8, 4), field(w, 5, 3));
        match op2 {
            0b010 => out.push(Stmt::Monitor {
                addr: c(u64::MAX),
                lo: c(0),
                hi: c(0),
            }),
            0b100 | 0b101 if crm & 3 == 3 => out.push(Stmt::Fence),
            _ => {}
        }
        return Some(out);
    }
    let rt = field(w, 0, 5);
    if w & !0x1f == 0xD50B_7420 {
        out.push(Stmt::Let(0, op2(Op::And, rz(rt), c(!63))));
        for i in 0..8u64 {
            out.push(Stmt::Store {
                size: 8,
                addr: op2(Op::Add, t(0), c(i * 8)),
                value: c(0),
            });
        }
        return Some(out);
    }
    if w & 0xFFF8_0000 == 0xD508_0000 {
        return Some(out);
    }
    if w & !0x1f == 0xD53B_4200 {
        wz(&mut out, rt, Expr::Nzcv);
        return Some(out);
    }
    if w & !0x1f == 0xD51B_4200 {
        out.push(Stmt::SetNzcv(op2(Op::And, rz(rt), c(0xf000_0000))));
        return Some(out);
    }
    if w & 0xFFF0_0000 == 0xD530_0000 {
        wz(&mut out, rt, Expr::SysReg(sysreg(w)?));
        return Some(out);
    }
    if w & 0xFFF0_0000 == 0xD510_0000 {
        out.push(Stmt::SetSysReg(sysreg(w)?, rz(rt)));
        return Some(out);
    }
    None
}
