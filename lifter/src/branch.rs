//! Branches, exceptions, and system registers.

use crate::bits::{bits, hx, ones, sext};
use crate::gpr::{r, set_reg, x};
use crate::{Insn, SimdLowering, Unsupported};

pub(crate) fn branch_sys(word: u32, pc: u64, simd: SimdLowering) -> Result<Insn, Unsupported> {
    if bits(word, 26, 5) == 0b00101 {
        let target = pc.wrapping_add((sext(bits(word, 0, 26), 26) * 4) as u64) & ones(64);
        return Ok(if bits(word, 31, 1) == 0 {
            Insn::B { target }
        } else {
            Insn::Bl { target }
        });
    }
    if bits(word, 25, 7) == 0b0101010 && bits(word, 4, 1) == 0 {
        let target = pc.wrapping_add((sext(bits(word, 5, 19), 19) * 4) as u64);
        let cond = bits(word, 0, 4);
        return Ok(if cond >= 14 {
            Insn::B { target }
        } else {
            Insn::BCond {
                target,
                cond: crate::gpr::cond_expr(cond),
            }
        });
    }
    if bits(word, 25, 6) == 0b011010 {
        let (sf, nz, rt) = (bits(word, 31, 1), bits(word, 24, 1), bits(word, 0, 5));
        let target = pc.wrapping_add((sext(bits(word, 5, 19), 19) * 4) as u64);
        let cond = format!(
            "{} {} 0",
            r(sf, rt, false),
            if nz == 0 { "==" } else { "!=" }
        );
        return Ok(Insn::BCond { target, cond });
    }
    if bits(word, 25, 6) == 0b011011 {
        let bit = (bits(word, 31, 1) << 5) | bits(word, 19, 5);
        let (nz, rt) = (bits(word, 24, 1), bits(word, 0, 5));
        let target = pc.wrapping_add((sext(bits(word, 5, 14), 14) * 4) as u64);
        let cond = format!(
            "(({} >> {bit}) & 1) {} 0",
            x(rt),
            if nz == 0 { "==" } else { "!=" }
        );
        return Ok(Insn::BCond { target, cond });
    }
    if bits(word, 25, 7) == 0b1101011 {
        return branch_reg(word);
    }
    if bits(word, 24, 8) == 0b11010100 {
        let (opc, ll, imm) = (bits(word, 21, 3), bits(word, 0, 5), bits(word, 5, 16));
        if opc == 0 && ll == 1 {
            return Ok(Insn::op(format!("rt_svc(c, {imm}, {});", hx(pc))));
        }
        if opc == 1 && ll == 0 {
            return Ok(Insn::trap(format!("rt_brk(c, {imm}, {});", hx(pc))));
        }
        return Err(Unsupported::new("exception"));
    }
    if bits(word, 22, 10) == 0b1101010100 {
        return system(word, simd);
    }
    Err(Unsupported::new(format!("branch_sys {word:08x}")))
}

fn branch_reg(word: u32) -> Result<Insn, Unsupported> {
    let mut opc = bits(word, 21, 4);
    let rn = bits(word, 5, 5);
    let op3 = bits(word, 10, 6);
    if bits(word, 16, 5) == 31 && (op3 == 2 || op3 == 3) && matches!(opc, 0 | 1 | 2 | 8 | 9) {
        opc &= 7;
    } else if bits(word, 16, 5) != 31 || op3 != 0 || bits(word, 0, 5) != 0 {
        return Err(Unsupported::new("branch reg variant"));
    }
    match opc {
        0 => Ok(Insn::Br { target: x(rn) }),
        1 => Ok(Insn::Blr { target: x(rn) }),
        2 => Ok(Insn::Ret),
        _ => Err(Unsupported::new("branch reg opc")),
    }
}

/// CLREX clears the monitor. DMB *LD and DMB *ST call `rt_dmb_ldst`, which is a
/// compiler barrier on x86-64 and a full fence elsewhere (`cpu.h`, Lichii
/// 20621cda9508). Every other barrier stays sequentially consistent.
fn barrier(op2: u32, crm: u32) -> String {
    if op2 == 2 {
        return "c->excl_addr = ~0ull;".to_string();
    }
    if op2 == 5 && matches!(crm & 3, 1 | 2) {
        return "rt_dmb_ldst();".to_string();
    }
    "__atomic_thread_fence(__ATOMIC_SEQ_CST);".to_string()
}

fn system(word: u32, simd: SimdLowering) -> Result<Insn, Unsupported> {
    let l = bits(word, 21, 1);
    let op0 = bits(word, 19, 2);
    let op1 = bits(word, 16, 3);
    let crn = bits(word, 12, 4);
    let crm = bits(word, 8, 4);
    let op2 = bits(word, 5, 3);
    let rt = bits(word, 0, 5);
    if op0 == 0 && l == 0 {
        if crn == 2 && op1 == 3 && rt == 31 {
            return Ok(Insn::op("/* hint */".to_string()));
        }
        if crn == 3 && op1 == 3 && rt == 31 {
            return Ok(Insn::op(barrier(op2, crm)));
        }
        return Err(Unsupported::new(format!("pstate/system {word:08x}")));
    }
    if op0 == 1 {
        if l == 0 && op1 == 3 && crn == 7 && crm == 4 && op2 == 1 {
            return Ok(Insn::op(format!(
                "memset((void*)(uintptr_t)({} & ~63ull), 0, 64);",
                x(rt)
            )));
        }
        return Ok(Insn::op("/* cache maintenance */".to_string()));
    }
    let key = (op0, op1, crn, crm, op2);
    let portable = simd == SimdLowering::C;
    if l != 0 {
        let src = match key {
            (3, 3, 13, 0, 3) => "c->tpidrro",
            (3, 3, 13, 0, 2) => "c->tpidr",
            (3, 3, 14, 0, 0) => "(uint64_t)rt_tick_hz()",
            (3, 3, 14, 0, 1) | (3, 3, 14, 0, 2) => "rt_ticks()",
            (3, 3, 4, 2, 0) => "c->nzcv",
            (3, 3, 4, 4, 0) if portable => "c->fpcr",
            (3, 3, 4, 4, 0) => "rt_get_fpcr()",
            (3, 3, 4, 4, 1) if portable => "c->fpsr",
            (3, 3, 4, 4, 1) => "rt_get_fpsr()",
            (3, 3, 0, 0, 7) => "4ull",
            (3, 3, 0, 0, 1) => "0x8444c004ull",
            _ => {
                return Err(Unsupported::new(format!(
                    "mrs ({op0}, {op1}, {crn}, {crm}, {op2})"
                )));
            }
        };
        return Ok(Insn::op(set_reg(1, rt, src, false)));
    }
    let value = x(rt);
    let code = match key {
        (3, 3, 13, 0, 2) => format!("c->tpidr = {value};"),
        (3, 3, 4, 2, 0) => format!("c->nzcv = {value} & 0xf0000000ull;"),
        (3, 3, 4, 4, 0) if portable => {
            format!("c->fpcr = {value} & 0x7c00000ull; rt_fpcr_sync(c);")
        }
        (3, 3, 4, 4, 0) => format!("rt_set_fpcr({value});"),
        (3, 3, 4, 4, 1) if portable => format!("c->fpsr = {value} & 0xf800009full;"),
        (3, 3, 4, 4, 1) => format!("rt_set_fpsr({value});"),
        _ => {
            return Err(Unsupported::new(format!(
                "msr ({op0}, {op1}, {crn}, {crm}, {op2})"
            )));
        }
    };
    Ok(Insn::op(code))
}
