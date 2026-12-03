//! Moves, selection and register permutations.
use super::*;

pub(super) fn mov(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(72, 4) != 15 {
        return Err(mode);
    }
    let dest = Dest::Reg(word.bits(16, 8) as u8);
    let val = match word.opcode() {
        0x802 => Val::Imm(word.word(1)),
        0x202 => {
            if word.bits(40, 24) != 0 {
                return Err(mode);
            }
            Val::Reg(word.bits(32, 8) as u8)
        }
        0xa02 => cbuf(word).map_err(|()| mode)?,
        0xc02 => Val::Ur(word.word(1) as u8),
        _ => return Err(mode),
    };
    Ok(Inst::Alu {
        dest,
        op: Alu::IAdd,
        a: Operand {
            val,
            abs: false,
            neg: false,
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn sel(word: Word, floating: bool, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let cond_bits = word.bits(87, 4);
    Ok(Inst::Sel {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        floating,
        cond: Guard {
            slot: (cond_bits & 7) as u8,
            negate: cond_bits & 8 != 0,
            uniform: false,
        },
        a: source(word, 0, floating).map_err(|()| mode)?,
        b: source(word, 1, floating).map_err(|()| mode)?,
        guard,
    })
}

pub(super) fn umov(word: Word, guard: Guard, immediate: bool) -> Result<Inst, Error> {
    let val = if immediate {
        Val::Imm(word.word(1))
    } else {
        Val::Ur(word.bits(32, 8) as u8)
    };
    Ok(Inst::Alu {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        op: Alu::IAdd,
        a: Operand {
            val,
            abs: false,
            neg: false,
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn swz(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.word(1) > 0xff {
        return Err(mode);
    }
    Ok(Inst::Swz {
        dest: word.bits(16, 8) as u8,
        a: word.bits(24, 8) as u8,
        b: word.bits(64, 8) as u8,
        lanes: word.word(1),
        guard,
    })
}

pub(super) fn prmt(
    word: Word,
    uniform: bool,
    guard: Guard,
    mode: Error,
) -> Result<Inst, Error> {
    if word.word(1) > 0xffff {
        return Err(mode);
    }
    let width = if uniform { 6 } else { 8 };
    Ok(Inst::Prmt {
        dest: word.bits(16, width) as u8,
        a: word.bits(24, width) as u8,
        c: word.bits(64, width) as u8,
        selector: word.word(1),
        uniform,
        guard,
    })
}

pub(super) fn usel(word: Word, opcode: u32, guard: Guard) -> Result<Inst, Error> {
    let b = if opcode == 0x887 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else {
        reg_or_ur(word, 32, true)
    };
    Ok(Inst::Sel {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        floating: false,
        cond: Guard {
            uniform: true,
            ..guard_field(word, 87)
        },
        a: reg_or_ur(word, 24, true),
        b,
        guard,
    })
}

pub(super) fn ucmp(word: Word, opcode: u32, guard: Guard) -> Result<Inst, Error> {
    let raw = word.bits(76, 3);
    let cmp = match raw & 7 {
        0 => Cmp::False,
        1 => Cmp::Lt,
        2 => Cmp::Eq,
        3 => Cmp::Le,
        4 => Cmp::Gt,
        5 => Cmp::Ne,
        6 => Cmp::Ge,
        _ => Cmp::True,
    };
    let b = if opcode == 0x88c {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else {
        reg_or_ur(word, 32, true)
    };
    let ex = (word.bits(72, 1) != 0).then(|| Guard {
        uniform: true,
        ..guard_field(word, 68)
    });
    Ok(Inst::SetPred {
        dest: word.bits(81, 3) as u8,
        second: word.bits(84, 3) as u8,
        uniform: true,
        floating: false,
        cmp,
        a: reg_or_ur(word, 24, true),
        b,
        signed: word.bits(73, 1) != 0,
        combine: word.bits(74, 2) as u8,
        input: Guard {
            uniform: true,
            ..guard_field(word, 87)
        },
        ex,
        guard,
    })
}
