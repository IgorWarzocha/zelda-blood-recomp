//! Native TEX operand/result packing, shared by provenance and emission.
use crate::instruction::Word;

pub(crate) struct Operands {
    pub coordinates: Vec<u8>,
    pub handle: Option<u8>,
    pub lod: Option<u8>,
    pub offset: Option<u8>,
    pub reference: Option<u8>,
}

/// Only ordinary TEX.LZ has an instruction-defined zero LOD independent of
/// fragment derivatives or a guest LOD/bias register. Coordinates remain the
/// floating-point, normalised D2 coordinates consumed by native_sample.
pub(crate) fn normalized_base_sample(word: Word) -> bool {
    if !matches!(word.opcode(), 0xb60 | 0xf60 | 0x361)
        || word.bits(61, 3) != 1
        || word.bits(87, 3) != 1
        || word.bits(77, 1) != 0
        || word.bits(81, 3) != 7
    {
        return false;
    }
    let operands = operands(word);
    operands.coordinates.len() == 2
        && operands.offset.is_none()
        && operands.reference.is_none()
        && operands.lod.is_none()
}

/// Packed result registers, including the optional second pair and FP16 pack.
pub(crate) fn destinations(word: Word, count: usize) -> impl Iterator<Item = u8> {
    let first = word.bits(16, 8);
    let second = word.bits(64, 8);
    let half = word.bits(79, 1) != 0;
    (0..if half { count.div_ceil(2) } else { count }).map(move |i| {
        let i = i as u32;
        let register = if half {
            if i == 0 {
                first
            } else if second != 255 {
                second
            } else {
                first.saturating_add(1)
            }
        } else if second != 255 && i >= 2 {
            second + i - 2
        } else if first == 255 {
            255
        } else {
            first + i
        };
        register.min(255) as u8
    })
}

pub(crate) fn operands(word: Word) -> Operands {
    let count = [1, 2, 3, 3, 2, 3, 0, 4][word.bits(61, 3) as usize];
    let bindless = word.opcode() == 0x361;
    let lod = matches!(word.bits(87, 3), 2 | 3 | 6 | 7);
    let offset = word.bits(76, 1) != 0;
    let reference = word.bits(78, 1) != 0;
    let total =
        count + u32::from(bindless) + u32::from(lod) + u32::from(offset) + u32::from(reference);
    // Non-scalar TEX keeps the coordinate vector in src0 and starts the
    // handle/LOD/offset/compare operands at src1, even if src0 is underfilled.
    // Scalar TEX balances its words across the two bases instead.
    let vector_tex = matches!(word.opcode(), 0xb60 | 0xf60 | 0x361) && word.bits(60, 1) == 0;
    let in_a = if vector_tex {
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
