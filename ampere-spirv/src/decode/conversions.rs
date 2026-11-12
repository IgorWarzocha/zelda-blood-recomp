//! Scalar conversion formats, rounding and source-subfield ownership.
use super::*;

pub(super) fn f2i(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let uniform = opcode == 0xd05;
    let destination = word.bits(75, 2);
    let source = word.bits(84, 2);
    let flush = word.bits(80, 1) != 0;
    let allowed = 0x0031_f900 | if uniform { 0x0800_0000 } else { 0 };
    // NTZ (bit 77) defines NaN -> zero. F64 and integer pairs need a
    // different register/result contract, not a scalar truncation alias.
    if word.word(2) & !allowed != 0
        || word.bits(77, 1) == 0
        || destination > 2
        || !matches!(source, 1 | 2)
        || (source == 1 && flush)
        || word.bits(91, 1) != u32::from(uniform)
    {
        return Err(mode);
    }
    let half = source == 1;
    let immediate = opcode == 0x905;
    let a = unary_source(word, opcode, true, half, mode)?;
    if half && (a.abs || a.neg) {
        return Err(mode);
    }
    Ok(conversion(
        word,
        Alu::F2I(FloatToInt {
            signed: word.bits(72, 1) != 0,
            width: 8 << destination,
            half_high: half.then_some(!immediate && word.bits(60, 1) != 0),
            rounding: ConversionRound::decode(word.bits(78, 2)),
            flush,
        }),
        a,
        guard,
    ))
}

pub(super) fn i2f(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let opcode = word.opcode();
    let uniform = matches!(opcode, 0xc45 | 0xd06);
    let destination = word.bits(75, 2);
    let source = word.bits(84, 2);
    let packed = matches!(opcode, 0x245 | 0xa45 | 0xc45);
    let allowed = 0x0030_dc00 | if uniform { 0x0800_0000 } else { 0 };
    if word.word(2) & !allowed != 0
        || !matches!(destination, 1 | 2)
        || source > 2
        || (packed && (source != 2 || destination != 2))
        || word.bits(91, 1) != u32::from(uniform)
    {
        return Err(mode);
    }
    let selector = word.bits(60, 2);
    if (source == 2 && selector != 0) || (source == 1 && selector > 1) {
        return Err(mode);
    }
    let a = unary_source(word, opcode, false, !packed && source < 2, mode)?;
    Ok(conversion(
        word,
        Alu::I2F(IntToFloat {
            signed: word.bits(74, 1) != 0,
            width: 8 << source,
            shift: if source < 2 {
                (selector * (8 << source)) as u8
            } else {
                0
            },
            rounding: ConversionRound::decode(word.bits(78, 2)),
            half: destination == 1,
        }),
        a,
        guard,
    ))
}

fn unary_source(
    word: Word,
    opcode: u32,
    floating: bool,
    subfield: bool,
    mode: Error,
) -> Result<Operand, Error> {
    if word.bits(24, 8) != 0 || word.word(3) & 0xc000_01ff != 0 {
        return Err(mode);
    }
    let immediate = opcode == 0x905;
    let constant = matches!(opcode, 0xb05 | 0xa45);
    let uniform = matches!(opcode, 0xd05 | 0xd06 | 0xc45);
    if immediate {
        return Ok(Operand {
            val: Val::Imm(word.word(1)),
            abs: false,
            neg: false,
        });
    }
    let base_mask = if constant {
        0x07ff_ffc0
    } else if uniform {
        0x3f
    } else {
        0xff
    };
    let selector_mask = if subfield {
        if floating { 0x1000_0000 } else { 0x3000_0000 }
    } else {
        0
    };
    let modifier_mask = if floating { 0xc000_0000 } else { 0 };
    if word.word(1) & !(base_mask | selector_mask | modifier_mask) != 0 {
        return Err(mode);
    }
    let val = if constant {
        cbuf(word).map_err(|()| mode)?
    } else if uniform {
        Val::Ur(word.bits(32, 6) as u8)
    } else {
        Val::Reg(word.bits(32, 8) as u8)
    };
    Ok(Operand {
        val,
        abs: floating && word.bits(62, 1) != 0,
        neg: floating && word.bits(63, 1) != 0,
    })
}

fn conversion(word: Word, op: Alu, a: Operand, guard: Guard) -> Inst {
    Inst::Alu {
        dest: Dest::Reg(word.bits(16, 8) as u8),
        op,
        a,
        b: zero_op(),
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    }
}
