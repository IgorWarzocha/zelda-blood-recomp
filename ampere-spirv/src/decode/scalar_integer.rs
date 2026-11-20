//! Integer arithmetic, bit operations, shifts and reductions.
use super::*;

pub(super) fn iadd(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let uniform = matches!(opcode, 0x890 | 0x290);
    let a = if uniform {
        Operand {
            val: Val::Ur(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        }
    } else {
        source(word, 0, false).map_err(|()| mode)?
    };
    let b = if uniform {
        Operand {
            val: Val::Ur(word.bits(32, 8) as u8),
            abs: false,
            neg: word.bits(63, 1) != 0,
        }
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    let dest = if uniform {
        Dest::Ur(word.bits(16, 8) as u8)
    } else {
        Dest::Reg(word.bits(16, 8) as u8)
    };
    Ok(Inst::Alu {
        dest,
        op: Alu::IAdd,
        a,
        b,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn imad(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if opcode == 0xe24 || opcode == 0x2a5 {
        let uniform = opcode == 0x2a5;
        return Ok(Inst::Alu {
            dest: if uniform {
                Dest::Ur(word.bits(16, 8) as u8)
            } else {
                Dest::Reg(word.bits(16, 8) as u8)
            },
            op: Alu::IMulAdd,
            a: reg_or_ur(word, 24, uniform),
            b: reg_or_ur(word, 32, true),
            c: reg_or_ur(word, 64, uniform),
            scale: 4,
            sat: false,
            guard,
        });
    }
    let uniform = matches!(opcode, 0x2a4 | 0x8a4);
    let a = reg_or_ur(word, 24, uniform);
    let b = if uniform && opcode == 0x8a4 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else if uniform {
        reg_or_ur(word, 32, true)
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    let c = reg_or_ur(word, 64, uniform);
    let mut c = c;
    if word.bits(75, 1) != 0 {
        c.neg = !c.neg;
    }
    Ok(Inst::Alu {
        dest: if uniform {
            Dest::Ur(word.bits(16, 8) as u8)
        } else {
            Dest::Reg(word.bits(16, 8) as u8)
        },
        op: Alu::IMulAdd,
        a,
        b,
        c,
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn lop3(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let uniform = matches!(opcode, 0x292 | 0x892);
    let a = reg_or_ur(word, 24, uniform);
    let b = if opcode == 0x812 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else if uniform {
        reg_or_ur(word, 32, true)
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    let c = reg_or_ur(word, 64, uniform);
    Ok(Inst::Alu {
        dest: if uniform {
            Dest::Ur(word.bits(16, 8) as u8)
        } else {
            Dest::Reg(word.bits(16, 8) as u8)
        },
        op: Alu::Lop3 {
            lut: word.bits(72, 8) as u8,
        },
        a,
        b,
        c,
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn imnmx(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let b = source(word, 1, false).map_err(|()| mode)?;
    let op = Alu::IMnmx {
        signed: word.bits(73, 1) != 0,
        select: guard_field(word, 87),
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn lea(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let shift = word.bits(75, 5);
    if word.bits(80, 1) != 0 {
        let amount = 32u32.saturating_sub(shift).min(31);
        let addend = if opcode == 0x811 {
            Operand {
                val: Val::Imm(word.word(1)),
                abs: false,
                neg: false,
            }
        } else {
            source(word, 1, false).map_err(|()| mode)?
        };
        return Ok(Inst::Alu {
            dest: Dest::Reg(word.bits(16, 8) as u8),
            op: Alu::LeaHi,
            a: Operand {
                val: Val::Reg(word.bits(24, 8) as u8),
                abs: false,
                neg: false,
            },
            b: Operand {
                val: Val::Imm(amount),
                abs: false,
                neg: false,
            },
            c: addend,
            scale: 4,
            sat: false,
            guard,
        });
    }
    let base = Operand {
        val: Val::Reg(word.bits(24, 8) as u8),
        abs: false,
        neg: false,
    };
    let index = if opcode == 0x811 {
        Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        }
    } else {
        source(word, 1, false).map_err(|()| mode)?
    };
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::IMulAdd,
        a: index,
        b: Operand {
            val: Val::Imm(1u32 << shift),
            abs: false,
            neg: false,
        },
        c: base,
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn shift_imm(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let amount = word.word(1);
    if amount > 32 {
        return Err(mode);
    }
    let signed = word.bits(73, 2) == 2;
    let right = word.bits(76, 1) != 0;
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: if !right {
            Alu::Shl
        } else if signed {
            Alu::Sar
        } else {
            Alu::Shr
        },
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(amount),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn mulhi(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::MulHi,
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn extend(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.word(1);
    if width > 32 || word.word(2) & !0x200 != 0 {
        return Err(mode);
    }
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::Extend {
            signed: word.bits(73, 1) != 0,
        },
        a: Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(width),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn bit_count(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let opcode = word.opcode();
    // FLO/POPC have both register and uniform-source forms. Only the
    // U-prefixed encodings select a uniform destination and predicate bank.
    let uniform_destination = matches!(opcode, 0x2bd | 0x2be | 0x2bf);
    let uniform_source = uniform_destination || matches!(opcode, 0xd00 | 0xd09);
    let source = word.bits(32, 8) as u8;
    let destination = word.bits(16, 8) as u8;
    let invert = word.bits(63, 1) != 0;
    let op = match opcode {
        0x300 | 0xd00 | 0x2bd => Alu::Flo {
            signed: opcode != 0x2bd && word.bits(73, 1) != 0,
            distance: word.bits(74, 1) != 0,
            invert: opcode != 0x2bd && invert,
        },
        0x309 | 0xd09 | 0x2bf => Alu::Popc { invert },
        0x301 | 0x2be => Alu::BitRev,
        _ => return Err(mode),
    };
    if (uniform_source && source > 63) || (uniform_destination && destination > 63) {
        return Err(mode);
    }
    Ok(Inst::Alu {
        dest: if uniform_destination {
            Dest::Ur(destination)
        } else {
            Dest::Reg(destination)
        },
        op,
        a: reg_or_ur(word, 32, uniform_source),
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn shift_any(
    word: Word,
    opcode: u32,
    guard: Guard,
    _mode: Error,
) -> Result<Inst, Error> {
    if opcode == 0x419 {
        return Ok(Inst::Native { word, guard });
    }
    let right = word.bits(76, 1) != 0;
    let (dest, a, b) = if opcode == 0x299 || opcode == 0x499 || opcode == 0xc19 {
        (
            Dest::Ur(word.bits(16, 8) as u8),
            reg_or_ur(word, 24, true),
            if opcode == 0x299 || opcode == 0x499 {
                Operand {
                    val: Val::Imm(word.word(1) & 31),
                    abs: false,
                    neg: false,
                }
            } else {
                reg_or_ur(word, 32, true)
            },
        )
    } else {
        (
            Dest::Reg(word.bits(16, 8) as u8),
            reg_or_ur(word, 24, false),
            if opcode == 0xa19 {
                Operand {
                    val: Val::Imm(word.word(1) & 31),
                    abs: false,
                    neg: false,
                }
            } else {
                reg_or_ur(word, 32, false)
            },
        )
    };
    Ok(Inst::Alu {
        dest,
        op: if right { Alu::Shr } else { Alu::Shl },
        a,
        b,
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn redux(word: Word, guard: Guard) -> Result<Inst, Error> {
    let scale = match word.word(2) {
        0x14000 => 356,
        0x10000 => 354,
        0x4000 => 358,
        0x8000 => 359,
        _ => 349,
    };
    Ok(Inst::Alu {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        op: Alu::Redux,
        a: reg_or_ur(word, 24, false),
        b: zero_op(),
        c: zero_op(),
        scale,
        sat: false,
        guard,
    })
}

pub(super) fn iabs(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op: Alu::IAbs,
        a: source(word, 1, false).map_err(|()| mode)?,
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}
