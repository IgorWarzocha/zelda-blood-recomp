//! Relative targets and special-register decoding.
use super::*;

pub(super) fn relative(word: Word, opcode: u32) -> i64 {
    let low = word.word(1) & if opcode == 0x947 { !3 } else { !0 };
    let raw = u64::from(low) | ((u64::from(word.word(2)) & 0x3_ffff) << 32);
    let rel = raw & ((1 << 50) - 1);
    if rel & (1 << 49) != 0 {
        rel as i64 - (1i64 << 50)
    } else {
        rel as i64
    }
}

pub(super) fn target_index(
    index: usize,
    word: Word,
    opcode: u32,
    len: usize,
) -> Result<usize, Error> {
    let byte = index as i64 * 16 + 16 + relative(word, opcode);
    if byte < 0 || byte % 16 != 0 {
        return Err(Error::Mode { index, opcode: 0 });
    }
    let target = (byte / 16) as usize;
    if target >= len {
        return Err(Error::Mode { index, opcode: 0 });
    }
    Ok(target)
}

pub(super) fn branch(
    index: usize,
    word: Word,
    opcode: u32,
    guard: Guard,
    len: usize,
) -> Result<Inst, Error> {
    let target = target_index(
        index,
        word,
        if opcode == 0x944 { 0x944 } else { 0x947 },
        len,
    )?;
    if opcode == 0x947 && word.bits(32, 2) == 2 {
        return Ok(Inst::Nop);
    }
    let condition = if opcode == 0x947 {
        guard_field(word, 87)
    } else {
        Guard::always()
    };
    Ok(Inst::Branch {
        target,
        guard: BranchGuard {
            execution: guard,
            condition,
        },
    })
}

pub(super) fn special(word: Word, dest: Dest, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let id = word.bits(72, 8);
    let known = id == 0
        || id == 132
        || (17..=19).contains(&id)
        || (29..=35).contains(&id)
        || (37..=39).contains(&id)
        || (56..=60).contains(&id);
    if word.word(1) != 0 || word.word(2) != id << 8 || !known {
        return Err(mode);
    }
    Ok(Inst::Special { dest, id, guard })
}

pub(super) fn zero_special(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let dest = word.bits(16, 8) as u8;
    let count = 1 + word.bits(80, 1) as u8;
    if word.word(1) != 0
        || word.bits(24, 8) != 0
        || word.word(2) & !0x0001_0000 != 0x0000_ff00
        || (dest != 255 && u16::from(dest) + u16::from(count) > 255)
    {
        return Err(mode);
    }
    Ok(Inst::ZeroRegs { dest, count, guard })
}
