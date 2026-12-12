use super::a64::{
    ir::{Expr, Insn, Stmt, SysReg},
    ops::Op,
};

pub fn instruction(insn: &Insn) -> Result<(), String> {
    // Only the explicitly decoded atomic subset owns an ordering contract.
    // Exclusive monitors and the inherited empty barrier IR remain unsupported.
    if ((insn.word >> 24) & 0x3f == 0b001000 && !super::a64::ordered::supported(insn.word))
        || insn.word & 0xffff_f01f == 0xd503_301f
    {
        return Err("unsupported exclusive memory instruction or barrier".into());
    }
    if insn.word & 0xffff_f01f == 0xd503_201f
        && insn.word != 0xd503_201f
        && !super::a64::pointer_auth::hint(insn.word)
    {
        return Err("non-NOP system hint".into());
    }
    if insn.word & 0xfff8_0000 == 0xd508_0000 {
        return Err("cache maintenance".into());
    }
    for stmt in &insn.stmts {
        match stmt {
            Stmt::Let(_, e)
            | Stmt::SetReg(_, e)
            | Stmt::SetSp(e)
            | Stmt::SetNzcv(e)
            | Stmt::SetSysReg(SysReg::TpidrEl0, e)
            | Stmt::SetVHalf { value: e, .. }
            | Stmt::JumpIf(e, _)
            | Stmt::JumpIndirect(e)
            | Stmt::CallIndirect(e)
            | Stmt::Return(e) => expr(e)?,
            Stmt::SetV { lo, hi, .. } => {
                expr(lo)?;
                expr(hi)?;
            }
            Stmt::Store { size, addr, value } | Stmt::AtomicStore { size, addr, value }
                if matches!(size, 1 | 2 | 4 | 8) =>
            {
                expr(addr)?;
                expr(value)?;
            }
            Stmt::Jump(_) | Stmt::Call(_) | Stmt::Svc(_) => {}
            _ => return Err("service, system state, exclusive, or fence".into()),
        }
    }
    Ok(())
}

fn expr(e: &Expr) -> Result<(), String> {
    match e {
        Expr::Const(_) | Expr::Reg(_) | Expr::Sp | Expr::Nzcv | Expr::Tmp(_) | Expr::V { .. } => {}
        Expr::SysReg(SysReg::TpidrEl0 | SysReg::TpidrroEl0) => {}
        Expr::Load { size, addr } | Expr::AtomicLoad { size, addr }
            if matches!(size, 1 | 2 | 4 | 8) =>
        {
            expr(addr)?
        }
        Expr::AtomicCas {
            size,
            addr,
            expected,
            value,
        } if matches!(size, 1 | 2 | 4 | 8) => {
            expr(addr)?;
            expr(expected)?;
            expr(value)?;
        }
        Expr::Op(op, args) => {
            use Op::*;
            if !matches!(
                op,
                Add | Sub
                    | And
                    | Or
                    | Xor
                    | Not
                    | Mul
                    | Zext8
                    | Zext16
                    | Zext32
                    | Sext8
                    | Sext16
                    | Sext32
                    | Lsl64
                    | Lsr64
                    | Asr64
                    | Ror64
                    | Lsl32
                    | Lsr32
                    | Asr32
                    | Ror32
                    | Smulh
                    | Umulh
                    | Clz64
                    | Clz32
                    | Rbit64
                    | Rbit32
                    | Rev64
                    | Rev32
                    | Rev32x2
                    | Rev16x4
                    | Rev16x2
                    | Cls64
                    | Cls32
                    | Udiv64
                    | Udiv32
                    | Sdiv64
                    | Sdiv32
                    | FlagsAdd64
                    | FlagsAdd32
                    | FlagsLogic64
                    | FlagsLogic32
                    | Carry
                    | Select
                    | Eq
                    | Ne
                    | Bit
                    | Ubfm64
                    | Ubfm32
                    | Sbfm64
                    | Sbfm32
                    | Bfm64
                    | Bfm32
                    | Extr64
                    | Extr32
                    | Cond
            ) {
                return Err(format!("scalar operation {op:?}"));
            }
            let const_start = match op {
                Ubfm64 | Ubfm32 | Sbfm64 | Sbfm32 | Cond => 1,
                Bfm64 | Bfm32 | Extr64 | Extr32 => 2,
                _ => args.len(),
            };
            if args[const_start..]
                .iter()
                .any(|a| !matches!(a, Expr::Const(_)))
            {
                return Err("nonconstant bitfield or condition".into());
            }
            for a in args {
                expr(a)?;
            }
        }
        _ => return Err("system-register expression".into()),
    }
    Ok(())
}
