//! Scalar floating arithmetic, conversion and packed-half decoding.
use super::*;

pub(super) fn float_bin(
    word: Word,
    op: Alu,
    scaled: bool,
    guard: Guard,
    mode: Error,
) -> Result<Inst, Error> {
    // Scalar floating SAT is bit 77; bit 80 selects denormal/FTZ behaviour.
    let scale = word.bits(84, 3);
    if scaled
        && (word.bits(76, 1) != 0 || scale == 0 || word.bits(81, 3) != 0 || word.bits(87, 4) != 0)
    {
        return Err(mode);
    }
    if !scaled && word.bits(81, 10) != 0 {
        return Err(mode);
    }
    let which_b = if matches!(word.bits(9, 3), 2 | 3 | 7) {
        2
    } else {
        1
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, which_b, true).map_err(|()| mode)?,
        c: zero_op(),
        scale,
        sat: word.bits(77, 1) != 0,
        guard,
    })
}

pub(super) fn float_tri(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(76, 1) != 0 {
        return Err(mode);
    }
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::FFma,
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, 1, true).map_err(|()| mode)?,
        c: source(word, 2, true).map_err(|()| mode)?,
        scale: 4,
        sat: word.bits(77, 1) != 0,
        guard,
    })
}

pub(super) fn float_minmax(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(74, 6) != 0 || word.bits(82, 5) != 0 {
        return Err(mode);
    }
    let op = if word.bits(87, 1) == 0 {
        Alu::FMin
    } else {
        Alu::FMax
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, 1, true).map_err(|()| mode)?,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn setp(word: Word, floating: bool, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let combine = word.bits(74, 2);
    if combine > 2 {
        return Err(mode);
    }
    let raw = if floating {
        word.bits(76, 4)
    } else {
        word.bits(76, 3)
    };
    let cmp = if floating {
        Cmp::Float(raw as u8)
    } else {
        match raw & 7 {
            0 => Cmp::False,
            1 => Cmp::Lt,
            2 => Cmp::Eq,
            3 => Cmp::Le,
            4 => Cmp::Gt,
            5 => Cmp::Ne,
            6 => Cmp::Ge,
            _ => Cmp::True,
        }
    };
    let input = word.bits(87, 4);
    Ok(Inst::SetPred {
        dest: word.bits(81, 3) as u8,
        second: word.bits(84, 3) as u8,
        uniform: false,
        floating,
        cmp,
        a: source(word, 0, floating).map_err(|()| mode)?,
        b: source(word, 1, floating).map_err(|()| mode)?,
        signed: !floating && word.bits(73, 1) != 0,
        combine: combine as u8,
        input: Guard {
            slot: (input & 7) as u8,
            negate: input & 8 != 0,
            uniform: false,
        },
        guard,
    })
}

pub(super) fn i2f(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::I2F {
            signed: word.bits(74, 1) != 0,
        },
        a: if word.opcode() == 0xd06 {
            reg_or_ur(word, 32, true)
        } else {
            source(word, 1, false).map_err(|_| mode)?
        },
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn f2i(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let val = if opcode == 0x905 {
        Val::Imm(word.word(1))
    } else if opcode == 0xb05 {
        cbuf(word).map_err(|()| mode)?
    } else if opcode == 0xd05 {
        Val::Ur(word.bits(32, 8) as u8)
    } else {
        Val::Reg(word.bits(32, 8) as u8)
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::F2I {
            signed: word.bits(72, 1) != 0,
        },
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

pub(super) fn mufu(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let op = word.bits(74, 6);
    if op > 9 || op == 6 || op == 7 {
        return Err(mode);
    }
    let val = if opcode == 0x908 {
        Val::Imm(word.word(1))
    } else if opcode == 0xb08 {
        cbuf(word).map_err(|()| mode)?
    } else if opcode == 0xd08 {
        Val::Ur(word.bits(32, 8) as u8)
    } else {
        source(word, 1, true).map_err(|()| mode)?.val
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Mufu { op: op as u8 },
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

pub(super) fn hadd(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::HAdd2,
        a: source(word, 0, false).map_err(|()| mode)?,
        b: source(word, 1, false).map_err(|()| mode)?,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn fset(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let raw = word.bits(76, 4);
    let cmp = Cmp::Float(raw as u8);
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Bits {
            cmp,
            floating: true,
            signed: false,
        },
        a: source(word, 0, true).map_err(|()| mode)?,
        b: source(word, 1, true).map_err(|()| mode)?,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn frnd(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Frnd {
            mode: word.bits(78, 2) as u8,
        },
        a: source(word, 1, true).map_err(|()| mode)?,
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn hfma(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::HFma,
        a: reg_or_ur(word, 24, false),
        b: reg_or_ur(word, 32, false),
        c: reg_or_ur(word, 64, false),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn pack_f16(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    let merge = word.bits(78, 1) != 0;
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::PackF16,
        a: reg_or_ur(word, if merge { 64 } else { 24 }, false),
        b: reg_or_ur(word, 32, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn half_mul(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::HMul2,
        a: reg_or_ur(word, 24, false),
        b: reg_or_ur(word, 32, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn f2ip(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::F2ip,
        a: reg_or_ur(word, 32, false),
        b: reg_or_ur(word, 24, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}
