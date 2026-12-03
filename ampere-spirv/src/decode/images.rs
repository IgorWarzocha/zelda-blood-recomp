//! Image, texture and graphics-attribute instruction decoding.
use super::*;

pub(super) fn ipa(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(32, 8) != 255 || word.bits(76, 2) > 1 || word.bits(79, 1) != 0 {
        return Err(mode);
    }
    let index = if word.opcode() == 0x526 {
        let uniform = word.bits(91, 1) != 0;
        let reg = if uniform {
            word.bits(24, 6) as u8
        } else {
            word.bits(24, 8) as u8
        };
        let zero = if uniform { 63 } else { 255 };
        (reg != zero).then_some((reg, uniform))
    } else {
        None
    };
    Ok(Inst::Ipa {
        dest: word.bits(16, 8) as u8,
        address: word.bits(64, 8) * 4,
        index,
        centroid: word.bits(76, 2) == 1,
        flat: word.bits(78, 1) != 0,
        guard,
    })
}

pub(super) fn attr_load(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let address = word.bits(40, 10);
    let count = word.bits(74, 2) + 1;
    if word.bits(77, 1) != 0 || word.bits(24, 8) != 255 || !address.is_multiple_of(4) {
        return Err(mode);
    }
    Ok(Inst::AttrLoad {
        dest: word.bits(16, 8) as u8,
        address,
        count: count as u8,
        guard,
    })
}

pub(super) fn attr_store(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let address = word.bits(40, 10);
    let count = word.bits(74, 2) + 1;
    if word.bits(77, 1) != 0
        || word.bits(79, 1) != 0
        || word.bits(24, 8) != 255
        || !address.is_multiple_of(4)
    {
        return Err(mode);
    }
    Ok(Inst::AttrStore {
        src: word.bits(32, 8) as u8,
        address,
        count: count as u8,
        guard,
    })
}

pub(super) fn tex(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let dim = word.bits(61, 3);
    if dim > 7 {
        return Err(mode);
    }
    let coords = [1u8, 2, 3, 3, 2, 3, 0, 4][dim as usize];
    let (index, index_reg) = if opcode == 0xb60 {
        (word.bits(40, 14), None)
    } else if opcode == 0xf60 {
        (0, Some(word.bits(40, 6) as u8))
    } else {
        (0, Some(word.bits(32, 8) as u8))
    };
    let base = word.bits(24, 8) as u8;
    let mut regs = [255u8; 4];
    for lane in 0..coords.min(4) {
        regs[lane as usize] = base.wrapping_add(lane);
    }
    Ok(Inst::Tex {
        dest: word.bits(16, 8) as u8,
        index,
        index_reg,
        dim: dim as u8,
        regs,
        mask: word.bits(72, 4) as u8,
        guard,
    })
}

pub(super) fn txq(word: Word, guard: Guard, _mode: Error) -> Result<Inst, Error> {
    Ok(Inst::TexSize {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        guard,
    })
}

pub(super) fn gather(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Gather {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        x: word.bits(24, 8) as u8,
        y: word.bits(24, 8).wrapping_add(1) as u8,
        component: word.bits(87, 2),
        guard,
    })
}

pub(super) fn query_lod(word: Word, _opcode: u32, guard: Guard) -> Result<Inst, Error> {
    let base = word.bits(24, 8) as u8;
    Ok(Inst::QueryLod {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        coords: [base, base.wrapping_add(1), base.wrapping_add(2)],
        count: match word.bits(61, 3) {
            0 => 1,
            2 | 3 => 3,
            _ => 2,
        },
        guard,
    })
}

pub(super) fn fetch(word: Word, guard: Guard) -> Result<Inst, Error> {
    let base = word.bits(24, 8) as u8;
    let dim = word.bits(61, 3);
    Ok(Inst::Fetch {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        coords: [base, base.wrapping_add(1), base.wrapping_add(2)],
        count: if dim == 2 || dim == 5 { 3 } else { 2 },
        mask: word.bits(72, 4) as u8,
        guard,
    })
}

pub(super) fn tex_grad(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let dim = word.bits(61, 3);
    if dim != 1 && dim != 5 {
        return Err(mode);
    }
    let base = word.bits(24, 8) as u8;
    Ok(Inst::TexGrad {
        dest: word.bits(16, 8) as u8,
        index: word.bits(40, 14),
        coords: [base, base.wrapping_add(1), base.wrapping_add(2)],
        deriv: word.bits(32, 8) as u8,
        count: if dim == 5 { 3 } else { 2 },
        mask: word.bits(72, 4) as u8,
        guard,
    })
}

pub(super) fn surface(word: Word, store: bool, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Mem {
        store,
        data: word.bits(if store { 32 } else { 16 }, 8) as u8,
        addr: word.bits(24, 8) as u8,
        offset: word.bits(40, 14) as i32,
        bytes: 4,
        signed: false,
        words: 1,
        guard,
    })
}
