//! Global, constant and local memory instruction decoding.
use super::*;

pub(super) fn mem(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let store = opcode == 0x386 || opcode == 0x986;
    let kind = word.bits(73, 3);
    if kind > 6 {
        return Err(mode);
    }
    let (bytes, signed, words) = match kind {
        0 => (1, false, 1),
        1 => (1, true, 1),
        2 => (2, false, 1),
        3 => (2, true, 1),
        4 => (4, false, 1),
        5 => (4, false, 2),
        _ => (4, false, 4),
    };
    let offset = (word.word(1) as i32) >> 8;
    Ok(Inst::Mem {
        store,
        data: word.bits(if store { 32 } else { 16 }, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset,
        bytes,
        signed,
        words,
        guard,
    })
}

pub(super) fn ldc(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.bits(73, 3);
    let mode_bits = word.bits(78, 2);
    if width > 5 || (mode_bits != 0 && mode_bits != 2) || (bank(word) >= 18 && bank(word) != 24) {
        return Err(mode);
    }
    let offset = word.bits(38, 16) as i16 as i32;
    Ok(Inst::Ldc {
        dest: word.bits(16, 8) as u8,
        addr: word.bits(24, 8) as u8,
        bank: bank(word),
        offset,
        words: if width == 5 { 2 } else { 1 },
        flat: mode_bits == 2,
        guard,
    })
}

pub(super) fn local(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let store = opcode != 0x983 && opcode != 0x984;
    let kind = word.bits(73, 3);
    if kind > 6 {
        return Err(mode);
    }
    let (bytes, signed, words) = match kind {
        0 => (1, false, 1),
        1 => (1, true, 1),
        2 => (2, false, 1),
        3 => (2, true, 1),
        4 => (4, false, 1),
        5 => (4, false, 2),
        _ => (4, false, 4),
    };
    Ok(Inst::Local {
        store,
        data: word.bits(if store { 32 } else { 16 }, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset: word.bits(40, 24),
        bytes,
        signed,
        words,
        guard,
    })
}

pub(super) fn uldc_indexed(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.bits(73, 3);
    if width > 5 || bank(word) >= 18 {
        return Err(mode);
    }
    Ok(Inst::CBufLoad {
        dest: word.bits(16, 8) as u8,
        bank: bank(word),
        byte: word.bits(38, 16),
        words: if width == 5 { 2 } else { 1 },
        index: Some(word.bits(24, 8) as u8),
        guard,
    })
}

pub(super) fn atom(word: Word, guard: Guard) -> Result<Inst, Error> {
    let raw = word.bits(40, 24);
    let offset = ((raw << 8) as i32) >> 8;
    Ok(Inst::Atom {
        dest: word.bits(16, 8) as u8,
        data: word.bits(32, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset,
        one: word.opcode() == 0xf8c,
        guard,
    })
}

pub(super) fn uldc(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let width = word.bits(73, 3);
    if width > 5 {
        return Err(mode);
    }
    let val = cbuf(word).map_err(|()| mode)?;
    let Val::CBuf { bank, byte } = val else {
        return Err(mode);
    };
    Ok(Inst::CBufLoad {
        dest: word.bits(16, 8) as u8,
        bank,
        byte,
        words: if width == 5 { 2 } else { 1 },
        index: None,
        guard,
    })
}
