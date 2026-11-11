use crate::attribute::{self, Slot};
use crate::error::Error;
use crate::instruction::Word;

pub(crate) struct Op {
    pub index: usize,
    pub effect: Effect,
}

#[derive(Clone, Copy)]
pub(crate) enum Effect {
    Nop,
    /// Write `bits` as an f32 register value. Destination 255 is omitted.
    Mov {
        dest: u8,
        bits: u32,
    },
    /// `dest = src * f32(factor)`, optionally absolute, negated, then saturated.
    Fmul {
        dest: u8,
        src: u8,
        factor: u32,
        absolute: bool,
        negate: bool,
        saturate: bool,
    },
    Load {
        dest: u8,
        slot: Slot,
    },
    /// `src == None` stores +0, the RZ source.
    Store {
        src: Option<u8>,
        slot: Slot,
    },
    Exit,
}

pub(crate) fn decode(words: &[Word]) -> Result<Vec<Op>, Error> {
    let mut ops = Vec::new();
    for (index, word) in words.iter().copied().enumerate() {
        if word.predicate() != 7 {
            return Err(Error::Mode { index });
        }
        let decoded = match word.opcode() {
            0x918 => nop(index, word)?,
            0x802 => mov(index, word)?,
            0x820 => fmul(index, word)?,
            0x321 => attribute(index, word, true)?,
            0x322 => attribute(index, word, false)?,
            0x94d => exit(index, word)?,
            opcode => return Err(Error::Opcode { index, opcode }),
        };
        ops.extend(decoded);
    }
    match ops.last() {
        Some(Op {
            effect: Effect::Exit,
            ..
        }) => Ok(ops),
        _ => Err(Error::Code),
    }
}

fn nop(index: usize, word: Word) -> Result<Vec<Op>, Error> {
    if word.word(1) != 0 || word.word(2) != 0 {
        return Err(Error::Mode { index });
    }
    Ok(vec![Op {
        index,
        effect: Effect::Nop,
    }])
}

fn mov(index: usize, word: Word) -> Result<Vec<Op>, Error> {
    if word.bits(72, 4) != 15 || word.bits(76, 16) != 0 {
        return Err(Error::Mode { index });
    }
    let dest = word.bits(16, 8);
    if dest == 255 {
        return Ok(Vec::new());
    }
    Ok(vec![Op {
        index,
        effect: Effect::Mov {
            dest: dest as u8,
            bits: word.word(1),
        },
    }])
}

fn fmul(index: usize, word: Word) -> Result<Vec<Op>, Error> {
    // Scale 4 is the identity factor. Other scales, rounding, and FTZ stay rejected.
    if word.bits(76, 1) != 0
        || word.bits(77, 1) != 0
        || word.bits(78, 2) != 0
        || word.bits(81, 3) != 0
        || word.bits(84, 3) != 4
        || word.bits(87, 4) != 0
        || word.bits(91, 1) != 0
    {
        return Err(Error::Mode { index });
    }
    Ok(vec![Op {
        index,
        effect: Effect::Fmul {
            dest: reg(word.bits(16, 8)),
            src: reg(word.bits(24, 8)),
            factor: word.word(1),
            absolute: word.bits(73, 1) != 0,
            negate: word.bits(72, 1) != 0,
            saturate: word.bits(80, 1) != 0,
        },
    }])
}

fn attribute(index: usize, word: Word, load: bool) -> Result<Vec<Op>, Error> {
    let address = word.bits(40, 10);
    let components = word.bits(74, 2) + 1;
    let vertex = if load {
        word.bits(32, 8)
    } else {
        word.bits(64, 8)
    };
    if word.bits(77, 1) != 0
        || word.bits(76, 1) != 0
        || word.bits(79, 1) != 0
        || word.bits(24, 8) != 255
        || vertex != 255
        || !address.is_multiple_of(4)
        || address + components * 4 > 0x400
    {
        return Err(Error::Mode { index });
    }
    let base = if load {
        word.bits(16, 8)
    } else {
        word.bits(32, 8)
    };
    if load && base == 255 {
        return Ok(Vec::new());
    }
    let zero = !load && base == 255;
    if !zero && base + components > 255 {
        return Err(Error::Register {
            index,
            register: base as u8,
        });
    }
    let mut ops = Vec::with_capacity(components as usize);
    for lane in 0..components {
        let at = address + lane * 4;
        let Some(slot) = attribute::slot(at, load) else {
            return Err(Error::Attribute {
                index,
                address: at as u16,
            });
        };
        let effect = if load {
            Effect::Load {
                dest: (base + lane) as u8,
                slot,
            }
        } else {
            Effect::Store {
                src: (!zero).then_some((base + lane) as u8),
                slot,
            }
        };
        ops.push(Op { index, effect });
    }
    Ok(ops)
}

fn exit(index: usize, word: Word) -> Result<Vec<Op>, Error> {
    if word.bits(84, 2) != 0 || word.bits(87, 4) != 7 {
        return Err(Error::Mode { index });
    }
    Ok(vec![Op {
        index,
        effect: Effect::Exit,
    }])
}

fn reg(value: u32) -> u8 {
    value as u8
}
