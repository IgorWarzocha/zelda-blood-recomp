//! IMAD.WIDE adds a product to a 64-bit pointer base.
use super::*;

pub(super) fn transfer(
    w: Word,
    index: usize,
    regs: &mut Bank<Origins>,
    carries: &mut Bank<Origins, 1, 7>,
    uniform: bool,
) {
    let destination = w.bits(16, 8) as usize;
    let source = w.bits(64, 8) as usize;
    let multiplicand = w.bits(24, 8) as usize;
    let multiplier = w.bits(32, 8) as usize;
    let limit = if uniform { 63 } else { 255 };
    let immediate = matches!(w.opcode(), 0x825 | 0x8a5);
    let cbuf = w.opcode() == 0x625;
    let signed = w.bits(73, 1) != 0;
    let carry = w.bits(81, 3) as usize;
    let supported = w.bits(72, 1) == 0
        && w.bits(74, 7) == 0
        && (!signed || carry == 7)
        && destination % 2 == 0
        && destination + 1 < limit
        && (cbuf || source + 1 < limit)
        && multiplicand <= limit
        && (immediate || if cbuf { source } else { multiplier } <= limit)
        && (!cbuf || w.bits(54, 5) < CBUF_COUNT as u32);
    let mut value = if supported && cbuf {
        Origins::one(Origin {
            bank: w.bits(54, 5) as u8,
            byte: w.bits(38, 16),
            stride: 1 << 31,
            producer: index * 4,
            part: 0,
            unmodified: true,
        })
    } else if supported {
        pair(regs, source)
    } else {
        Origins::default()
    };
    let zero_product = multiplicand == limit
        || (immediate && w.word(1) == 0)
        || (!immediate && !cbuf && multiplier == limit);
    if !zero_product {
        for origin in &mut value.0 {
            origin.unmodified = false;
        }
    }
    if destination < limit {
        regs[destination] = value.clone();
    }
    if destination + 1 < limit {
        for origin in &mut value.0 {
            origin.part = 1;
        }
        regs[destination + 1] = value;
    }
    if carry < 7 {
        carries.reset(carry);
    }
}
