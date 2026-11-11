//! Native TEX operand packing, shared by resource provenance and emission.
use crate::instruction::Word;

pub(crate) struct Operands {
    pub coordinates: Vec<u8>,
    pub handle: Option<u8>,
    pub lod: Option<u8>,
    pub offset: Option<u8>,
    pub reference: Option<u8>,
}

pub(crate) fn operands(word: Word) -> Operands {
    let count = [1, 2, 3, 3, 2, 3, 0, 4][word.bits(61, 3) as usize];
    let bindless = word.opcode() == 0x361;
    let lod = matches!(word.bits(87, 3), 2 | 3 | 6 | 7);
    let offset = word.bits(76, 1) != 0;
    let reference = word.bits(78, 1) != 0;
    let total =
        count + u32::from(bindless) + u32::from(lod) + u32::from(offset) + u32::from(reference);
    let in_a = if bindless && word.bits(60, 1) == 0 {
        count
    } else if total <= 4 {
        total.div_ceil(2)
    } else if bindless {
        count
    } else {
        4
    };
    let value = |i: u32| {
        let (base, offset) = if i < in_a {
            (word.bits(24, 8), i)
        } else {
            (word.bits(32, 8), i - in_a)
        };
        if base == 255 {
            255
        } else {
            base.saturating_add(offset).min(255) as u8
        }
    };
    let mut next = count + u32::from(bindless);
    let mut take = |enabled: bool| {
        enabled.then(|| {
            let register = value(next);
            next += 1;
            register
        })
    };
    Operands {
        coordinates: (0..count).map(value).collect(),
        handle: bindless.then(|| value(count)),
        lod: take(lod),
        offset: take(offset),
        reference: take(reference),
    }
}
