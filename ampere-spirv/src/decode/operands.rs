//! Native operand forms, predication, constant-bank fields and aliases.
use super::*;

#[derive(Clone, Copy)]
pub(crate) struct HalfSource {
    pub value: Operand,
    pub swizzle: u32,
    pub absolute: bool,
    pub negate: bool,
}

pub(crate) fn half_source(word: Word, which: u32) -> Result<HalfSource, ()> {
    let value = source(word, which, false)?;
    if matches!(value.val, Val::Ur(_)) {
        return Err(());
    }
    let (swizzle, absolute, negate) = if which == 0 {
        (74, 73, 72)
    } else if matches!(value.val, Val::Imm(_)) {
        return Ok(HalfSource {
            value,
            swizzle: 0,
            absolute: false,
            negate: false,
        });
    } else if matches!(value.val, Val::CBuf { .. }) {
        (60, 62, 63)
    } else if which == 2 || matches!(word.bits(9, 3), 2 | 3 | 7) {
        (81, 83, 84)
    } else {
        (60, 62, 63)
    };
    Ok(HalfSource {
        value,
        swizzle: word.bits(swizzle, 2),
        absolute: word.bits(absolute, 1) != 0,
        negate: word.bits(negate, 1) != 0,
    })
}

pub(super) fn alias(opcode: u32) -> u32 {
    match opcode {
        0x4a4 => 0x424,
        0x896 => 0x816,
        0x8a5 => 0x825,
        other => other,
    }
}

pub(super) fn guard(word: Word) -> Guard {
    let predicate = word.predicate();
    Guard {
        slot: (predicate & 7) as u8,
        negate: predicate & 8 != 0,
        uniform: matches!(
            word.opcode(),
            0x2a4
                | 0x4a4
                | 0x8a4
                | 0x891
                | 0x890
                | 0x290
                | 0x292
                | 0x892
                | 0x291
                | 0x896
                | 0x8a5
                | 0xabb
                | 0xab9
                | 0xc82
                | 0x882
                | 0x899
                | 0x299
                | 0x499
                | 0x28c
                | 0x88c
                | 0x287
                | 0x887
                | 0x89c
                | 0x883
                | 0x2bd
                | 0x2be
                | 0x2bf
        ),
    }
}

pub(super) fn zero_op() -> Operand {
    Operand {
        val: Val::Imm(0),
        abs: false,
        neg: false,
    }
}

pub(super) fn bank(word: Word) -> u32 {
    word.bits(54, 5)
}

pub(crate) fn cbuf(word: Word) -> Result<Val, ()> {
    let byte = word.bits(38, 16);
    let bank = bank(word);
    if word.bits(91, 1) != 0 || (bank >= 18 && bank != 24) || !byte.is_multiple_of(4) {
        return Err(());
    }
    Ok(Val::CBuf { bank, byte })
}

pub(crate) fn source(word: Word, which: u32, floating: bool) -> Result<Operand, ()> {
    let form = word.bits(9, 3);
    if which == 0 {
        return Ok(Operand {
            val: Val::Reg(word.bits(24, 8) as u8),
            abs: floating && word.bits(73, 1) != 0,
            neg: floating && word.bits(72, 1) != 0,
        });
    }
    let wide = if which == 1 {
        matches!(form, 4 | 5 | 6)
    } else {
        matches!(form, 2 | 3 | 7)
    };
    if wide {
        let val = if form == 6 || form == 7 {
            Val::Ur(word.bits(32, 8) as u8)
        } else if form == 4 || form == 2 {
            Val::Imm(word.word(1))
        } else {
            cbuf(word)?
        };
        let (abs, neg) = if matches!(val, Val::Imm(_)) {
            (false, false)
        } else {
            (word.bits(62, 1) != 0, word.bits(63, 1) != 0)
        };
        return Ok(Operand {
            val,
            abs: floating && abs,
            neg: floating && neg,
        });
    }
    let upper = if which == 1 {
        matches!(form, 2 | 3 | 7)
    } else {
        true
    };
    let bit = if upper { 64 } else { 32 };
    let abs_bit = if upper { 74 } else { 62 };
    let neg_bit = if upper { 75 } else { 63 };
    Ok(Operand {
        val: Val::Reg(word.bits(bit, 8) as u8),
        abs: floating && word.bits(abs_bit, 1) != 0,
        neg: floating && word.bits(neg_bit, 1) != 0,
    })
}

pub(super) fn reg_or_ur(word: Word, bit: u32, uniform: bool) -> Operand {
    let raw = word.bits(bit, 8) as u8;
    Operand {
        val: if uniform { Val::Ur(raw) } else { Val::Reg(raw) },
        abs: false,
        neg: false,
    }
}

pub(super) fn guard_field(word: Word, bit: u32) -> Guard {
    let value = word.bits(bit, 4);
    Guard {
        slot: (value & 7) as u8,
        negate: value & 8 != 0,
        uniform: false,
    }
}
