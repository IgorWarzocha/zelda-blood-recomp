//! Scalar floating arithmetic, conversion and packed-half decoding.
use super::*;

pub(super) fn float_bin(
    word: Word,
    op: Alu,
    scaled: bool,
    guard: Guard,
    mode: Error,
) -> Result<Inst, Error> {
    // SAT is bit 77. Bit 76 on a scaled FMUL is DNZ. Bit 80 is FTZ.
    // Bits 78-79 are rounding. Directed modes require the unscaled non-DNZ form.
    let scale = word.bits(84, 3);
    let rounding = word.bits(78, 2);
    let flush = word.bits(80, 1) != 0;
    let dnz = scaled && word.bits(76, 1) != 0;
    if scaled
        && (scale == 0
            || word.bits(81, 3) != 0
            || word.bits(87, 4) != 0
            || (rounding != 0 && (dnz || scale != 4)))
    {
        return Err(mode);
    }
    if !scaled && word.bits(81, 10) != 0 {
        return Err(mode);
    }
    let op = if dnz {
        Alu::FMulDnz { flush }
    } else if scaled && rounding != 0 {
        Alu::FMulDirected {
            round: match rounding {
                1 => MultiplyRound::Down,
                2 => MultiplyRound::Up,
                _ => MultiplyRound::TowardZero,
            },
            flush,
        }
    } else {
        op
    };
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
    // NVIDIA's original PASS13 disassembly proves bits 78-79 = 3 is FFMA.RZ.
    // Its preserving non-DNZ/non-SAT form has an exact integer implementation.
    let dnz = word.bits(76, 1) != 0;
    let flush = word.bits(80, 1) != 0;
    let sat = word.bits(77, 1) != 0;
    let op = match word.bits(78, 2) {
        0 if dnz => Alu::FFmaDnz { flush },
        0 => Alu::FFma,
        3 if !dnz && !flush && !sat => Alu::FFmaRtz,
        _ => return Err(mode),
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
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
        Cmp::Float {
            code: raw as u8,
            flush: word.bits(80, 1) != 0,
        }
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
    let ex = (!floating && word.bits(72, 1) != 0).then(|| {
        let low = word.bits(68, 4);
        Guard {
            slot: (low & 7) as u8,
            negate: low & 8 != 0,
            uniform: false,
        }
    });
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
        ex,
        guard,
    })
}

pub(super) fn mufu(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let op = word.bits(74, 6);
    if op > 9 || op == 6 || op == 7 {
        return Err(mode);
    }
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Mufu { op: op as u8 },
        // Preserve source modifiers before the special function. The shared
        // decoder keeps immediate high bits as literal data, not abs/neg flags.
        a: source(word, 1, true).map_err(|()| mode)?,
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn fset(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let combine = word.bits(74, 2);
    if word.bits(64, 8) != 0
        || combine == 3
        || word.bits(81, 6) != 0
        || (word.opcode() != 0xc0a && word.bits(91, 1) != 0)
    {
        return Err(mode);
    }
    let predicate = word.bits(87, 4);
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::FloatSet {
            cmp: word.bits(76, 4) as u8,
            combine: combine as u8,
            input: Guard {
                slot: (predicate & 7) as u8,
                negate: predicate & 8 != 0,
                uniform: false,
            },
            flush: word.bits(80, 1) != 0,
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

pub(super) fn pack_f16(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(62, 2) != 0
        || word.bits(72, 6) != 0
        || word.bits(79, 2) != 0
        || word.bits(81, 10) != 0
        || word.bits(91, 1) != 0
    {
        return Err(mode);
    }
    let merge = word.bits(78, 1) != 0;
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::PackF16 { merge },
        a: reg_or_ur(word, if merge { 64 } else { 24 }, false),
        b: reg_or_ur(word, 32, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn f2ip(word: Word, guard: Guard) -> Result<Inst, Error> {
    let rounding = match word.bits(78, 2) {
        0 => ConversionRound::NearestEven,
        1 => ConversionRound::Floor,
        2 => ConversionRound::Ceil,
        _ => ConversionRound::Trunc,
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::F2ip { rounding },
        // NVIDIA F2IP packs bits(32, 8) into byte 0 (low) and bits(24, 8) into byte 1 (high).
        a: reg_or_ur(word, 32, false),
        b: reg_or_ur(word, 24, false),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}
