//! Warp collectives and predicate-register transfers.
use super::*;

pub(super) fn plop(word: Word, guard: Guard) -> Result<Inst, Error> {
    let lut = (word.bits(64, 3) | (word.bits(72, 5) << 3)) as u8;
    Ok(Inst::Plop {
        dest: word.bits(81, 3) as u8,
        lut,
        sources: [
            guard_field(word, 87),
            guard_field(word, 77),
            guard_field(word, 68),
        ],
        guard,
    })
}

pub(super) fn ushf(word: Word, guard: Guard) -> Result<Inst, Error> {
    Ok(Inst::Alu {
        dest: Dest::Ur(word.bits(16, 8) as u8),
        op: Alu::Shr,
        a: Operand {
            val: Val::Ur(word.bits(24, 8) as u8),
            abs: false,
            neg: false,
        },
        b: Operand {
            val: Val::Imm(word.word(1) & 31),
            abs: false,
            neg: false,
        },
        c: zero_op(),
        scale: 4,
        sat: false,
        guard,
    })
}

pub(super) fn shfl(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if opcode == 0xf89 && word.word(2) != 0x000e_0000 {
        return Err(mode);
    }
    let lane_reg = (opcode == 0x589).then_some(word.bits(32, 8) as u8);
    Ok(Inst::Shuffle {
        dest: word.bits(16, 8) as u8,
        src: word.bits(24, 8) as u8,
        lane: word.bits(53, 5),
        lane_reg,
        guard,
    })
}

pub(super) fn r2p(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.bits(16, 8) != 0 || word.word(1) > 0x7f {
        return Err(mode);
    }
    Ok(Inst::R2p {
        src: word.bits(24, 8) as u8,
        mask: word.word(1),
        byte: word.bits(76, 2),
        guard,
    })
}

pub(super) fn p2r(word: Word, guard: Guard, mode: Error) -> Result<Inst, Error> {
    if word.word(1) > 0x7f {
        return Err(mode);
    }
    Ok(Inst::P2r {
        dest: word.bits(16, 8) as u8,
        src: word.bits(24, 8) as u8,
        mask: word.word(1),
        byte: word.bits(76, 2),
        uniform: false,
        guard,
    })
}

pub(super) fn vote(word: Word, opcode: u32, guard: Guard, mode: Error) -> Result<Inst, Error> {
    let op = word.bits(72, 2);
    if op > 2 {
        return Err(mode);
    }
    let dest = if opcode == 0x886 {
        Dest::Ur(word.bits(16, 8) as u8)
    } else {
        Dest::Reg(word.bits(16, 8) as u8)
    };
    Ok(Inst::Vote {
        dest,
        pred: guard_field(word, 87),
        op: op as u8,
        guard,
    })
}
