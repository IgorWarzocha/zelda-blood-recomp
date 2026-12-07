//! Conservative GPR preservation for source register proofs.
use crate::{
    decode::{Dest, Inst},
    instruction::Word,
};

pub(crate) fn preserves(inst: &Inst, register: u8) -> bool {
    let outside =
        |first: u8, count: u8| (0..count).all(|part| first.wrapping_add(part) != register);
    match *inst {
        Inst::Alu { dest, .. }
        | Inst::Sel { dest, .. }
        | Inst::Special { dest, .. }
        | Inst::Vote { dest, .. } => !matches!(dest, Dest::Reg(dest) if dest == register),
        Inst::ZeroRegs { dest, count, .. } | Inst::AttrLoad { dest, count, .. } => {
            outside(dest, count)
        }
        Inst::Mem {
            store, data, words, ..
        }
        | Inst::Local {
            store, data, words, ..
        } => store || outside(data, words),
        Inst::Ldc { dest, words, .. } => outside(dest, words),
        Inst::Tex { dest, mask, .. }
        | Inst::TexGrad { dest, mask, .. }
        | Inst::Fetch { dest, mask, .. } => outside(dest, mask.count_ones() as u8),
        Inst::Gather { dest, .. } => outside(dest, 4),
        Inst::Ipa { dest, .. }
        | Inst::Swz { dest, .. }
        | Inst::TexSize { dest, .. }
        | Inst::Shuffle { dest, .. }
        | Inst::QueryLod { dest, .. }
        | Inst::Atom { dest, .. }
        | Inst::Transpose { dest, .. } => dest != register,
        Inst::P2r { dest, uniform, .. } | Inst::Prmt { dest, uniform, .. } => {
            uniform || dest != register
        }
        Inst::Native { word, .. } => native(word, register),
        Inst::Nop
        | Inst::SetPred { .. }
        | Inst::Plop { .. }
        | Inst::Barrier
        | Inst::AttrStore { .. }
        | Inst::R2p { .. }
        | Inst::Match { .. }
        | Inst::CBufLoad { .. } => true,
        // Control edges require their own interval and dominance proof.
        Inst::Branch { .. } | Inst::Exit { .. } | Inst::Kill { .. } | Inst::Indirect { .. } => {
            false
        }
    }
}

fn native(word: Word, register: u8) -> bool {
    let op = word.opcode();
    let first = word.bits(16, 8) as u8;
    let outside = |count: u32| {
        (0..count).all(|part| u32::from(first).saturating_add(part).min(255) != u32::from(register))
    };
    if crate::analysis::image_use(word, 0).is_some() {
        let count = word.bits(72, 4).count_ones() as usize;
        return match op {
            0xb9b | 0x59f => true,
            0x593 => outside(1),
            0xb97 => outside(count as u32),
            _ => crate::texture::destinations(word, count).all(|dest| dest != register),
        };
    }
    match op {
        // Stores, fences, predicates and UR writers do not touch GPR links.
        0x386 | 0x986 | 0x387 | 0x388 | 0x987 | 0x988 | 0x98e | 0xfae | 0x324 | 0x924 | 0x992
        | 0x9ab | 0xb1d | 0x91a | 0x9af | 0x81c | 0x89c | 0x234 | 0x434 | 0x634 | 0x290 | 0x890
        | 0x291 | 0x891 | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5
        | 0x8a5 | 0x3c2 | 0x3c4 | 0x886 | 0xab9 | 0xabb => true,
        0x225 | 0x625 | 0x825 | 0x23c => outside(2),
        0x381 | 0x981 | 0x983 | 0x984 | 0xb82 => outside(match word.bits(73, 3) {
            5 => 2,
            6 => 4,
            _ => 1,
        }),
        0x83b => outside(1 << word.bits(72, 2)),
        0x9a8 | 0x3a8 | 0x3a9 | 0xf8c | 0x38c | 0x38d => {
            outside(if matches!(word.bits(73, 3), 2 | 5) {
                2
            } else {
                1
            })
        }
        0x210 | 0x810 | 0xa10 | 0xc10 | 0x211 | 0x811 | 0xa11 | 0xc11 | 0x224 | 0x424 | 0x624
        | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x227 | 0x827 | 0xa27 | 0x212 | 0x812 | 0xa12 | 0xc12
        | 0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x209 | 0x809 | 0xa09 | 0xc09 | 0x230 | 0x430
        | 0x630 | 0x231 | 0x431 | 0x631 | 0x831 | 0xa31 | 0x232 | 0x832 | 0xa32 | 0x240 | 0x840
        | 0x806 | 0x589 | 0x989 | 0xf89 | 0x23a => outside(1),
        // An unmodelled destination can include secondary registers.
        _ => false,
    }
}

pub(crate) fn preserves_ur(inst: &Inst, register: u8) -> bool {
    let outside =
        |first: u8, count: u8| (0..count).all(|part| first.wrapping_add(part) != register);
    match *inst {
        Inst::Alu { dest, .. }
        | Inst::Sel { dest, .. }
        | Inst::Special { dest, .. }
        | Inst::Vote { dest, .. } => !matches!(dest, Dest::Ur(dest) if dest == register),
        Inst::P2r { dest, uniform, .. } | Inst::Prmt { dest, uniform, .. } => {
            !uniform || dest != register
        }
        Inst::CBufLoad { dest, words, .. } => outside(dest, words),
        Inst::Native { word, .. } => native_ur(word, register),
        Inst::Nop
        | Inst::SetPred { .. }
        | Inst::Plop { .. }
        | Inst::Barrier
        | Inst::ZeroRegs { .. }
        | Inst::AttrLoad { .. }
        | Inst::AttrStore { .. }
        | Inst::Mem { .. }
        | Inst::Local { .. }
        | Inst::Ldc { .. }
        | Inst::Tex { .. }
        | Inst::TexGrad { .. }
        | Inst::Fetch { .. }
        | Inst::Gather { .. }
        | Inst::Ipa { .. }
        | Inst::Swz { .. }
        | Inst::TexSize { .. }
        | Inst::Shuffle { .. }
        | Inst::QueryLod { .. }
        | Inst::Atom { .. }
        | Inst::Transpose { .. }
        | Inst::R2p { .. }
        | Inst::Match { .. } => true,
        Inst::Branch { .. } | Inst::Exit { .. } | Inst::Kill { .. } | Inst::Indirect { .. } => {
            false
        }
    }
}

fn native_ur(word: Word, register: u8) -> bool {
    let op = word.opcode();
    let first = word.bits(16, 6) as u8;
    let outside = |count: u32| {
        (0..count).all(|part| u32::from(first).saturating_add(part).min(63) != u32::from(register))
    };
    if crate::analysis::image_use(word, 0).is_some() {
        return true;
    }
    match op {
        // Uniform register writers.
        0x290 | 0x890 | 0x291 | 0x891 | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4
        | 0x8a4 | 0x3c2 | 0x3c4 | 0x886 => outside(1),
        0x2a5 | 0x8a5 => outside(2),
        0xab9 | 0xabb => outside(match word.bits(73, 3) {
            5 => 2,
            6 => 4,
            _ => 1,
        }),
        // Known non-UR native instructions.
        0x381 | 0x981 | 0x386 | 0x986 | 0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988 | 0x98e
        | 0x9a8 | 0x3a8 | 0x3a9 | 0xf8c | 0x38c | 0x38d | 0xfae | 0x324 | 0x924 | 0x992 | 0x9ab
        | 0xb1d | 0x91a | 0x9af | 0x81c | 0x89c | 0x234 | 0x434 | 0x634 | 0x225 | 0x625 | 0x825
        | 0x23c | 0x83b | 0xb82 | 0x210 | 0x810 | 0xa10 | 0xc10 | 0x211 | 0x811 | 0xa11 | 0xc11
        | 0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x227 | 0x827 | 0xa27 | 0x212
        | 0x812 | 0xa12 | 0xc12 | 0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x209 | 0x809 | 0xa09
        | 0xc09 | 0x230 | 0x430 | 0x630 | 0x231 | 0x431 | 0x631 | 0x831 | 0xa31 | 0x232 | 0x832
        | 0xa32 | 0x240 | 0x840 | 0x806 | 0x589 | 0x989 | 0xf89 | 0x23a | 0x923 | 0x927 => true,
        _ => false,
    }
}

pub(crate) fn preserves_upred(inst: &Inst, pred: u8) -> bool {
    match *inst {
        Inst::SetPred {
            dest,
            second,
            uniform: true,
            ..
        } => dest != pred && second != pred,
        Inst::Plop { dest, .. } => dest != pred,
        Inst::Vote {
            dest: Dest::Ur(_), ..
        } => false,
        Inst::Native { word, .. } => match word.opcode() {
            0x89c => word.bits(81, 3) as u8 != pred && word.bits(84, 3) as u8 != pred,
            0x290 | 0x890 | 0x291 | 0x891 | 0x292 | 0x892 | 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5
            | 0x8a5 | 0x886 => word.bits(81, 3) as u8 != pred,
            0x299 | 0x499 | 0x899 | 0xab9 | 0xabb | 0x3c2 | 0x3c4 => true,
            _ => native_ur(word, 63),
        },
        Inst::Branch { .. } | Inst::Exit { .. } | Inst::Kill { .. } | Inst::Indirect { .. } => {
            false
        }
        _ => true,
    }
}
