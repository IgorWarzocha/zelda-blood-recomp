//! Instruction transfer of register congruences, pointer origins and clobbers.
use super::*;

pub(super) fn step(
    index: usize,
    words: &[Word],
    instructions: &[Inst],
    state: &mut flow::State,
    mut facts: Option<&mut consumer::Facts>,
) {
    let instruction = &instructions[index];
    let flow::State {
        indices,
        origins,
        uniform,
        carries,
    } = state;
    let word = words[index];
    let op = word.opcode();
    if super::image_use(word, index as u32 * 16).is_some() {
        let count = word.bits(72, 4).count_ones() as usize;
        match op {
            0xb9b | 0x59f => {}
            0x593 => clear(indices, origins, word.bits(16, 8) as usize, 1),
            0xb97 => clear(indices, origins, word.bits(16, 8) as usize, count),
            _ => {
                for register in crate::texture::destinations(word, count) {
                    clear(indices, origins, usize::from(register), 1);
                }
            }
        }
        return;
    }
    let input = if facts.is_some() || matches!(op, 0x381 | 0x981) {
        arithmetic::address(word, origins, uniform)
    } else {
        Origins::default()
    };
    if let Some(facts) = facts.as_deref_mut() {
        consumer::record(index, word, &input, uniform, facts);
    }
    if arithmetic::transfer(word, index, origins, uniform, carries) {
        if !matches!(
            op,
            0xab9 | 0xabb | 0x290 | 0x890 | 0x3c2 | 0xc82 | 0x2a5 | 0x8a5
        ) {
            indices.reset(word.bits(16, 8) as usize);
            if matches!(op, 0x225 | 0x625 | 0x825) {
                indices.reset((word.bits(16, 8) as usize + 1).min(255));
            }
        }
        return;
    }
    if let Inst::Native { .. } = instruction {
        if matches!(
            op,
            0x211
                | 0x811
                | 0xc11
                | 0xa11
                | 0x291
                | 0x891
                | 0x224
                | 0x424
                | 0x624
                | 0x824
                | 0xa24
                | 0xc24
                | 0xe24
                | 0x227
                | 0x827
                | 0xa27
                | 0x625
                | 0x2a4
                | 0x4a4
                | 0x8a4
                | 0x212
                | 0x812
                | 0xa12
                | 0xc12
                | 0x292
                | 0x892
                | 0x3a1
        ) {
            let target = word.bits(81, 3) as usize;
            let uniform_predicate =
                matches!(op, 0x291 | 0x891 | 0x2a4 | 0x4a4 | 0x8a4 | 0x292 | 0x892);
            if target < 7 {
                carries[usize::from(uniform_predicate)].reset(target);
            }
        }
    }
    match instruction {
        Inst::ZeroRegs { dest, count, .. } => {
            for register in usize::from(*dest)..(usize::from(*dest) + usize::from(*count)).min(255)
            {
                indices[register] = Indices::one(Congruence {
                    stride: 1 << 31,
                    byte: 0,
                });
                origins.reset(register);
            }
        }
        Inst::Native { .. }
            if (op == 0x811 && word.bits(80, 1) == 0 && word.bits(72, 3) == 0)
                || (op == 0x819
                    && word.bits(76, 1) == 0
                    && word.bits(80, 1) == 0
                    && word.word(1) < 32) =>
        {
            let destination = word.bits(16, 8) as usize;
            let source = word.bits(24, 8) as usize;
            let shift = if op == 0x811 {
                word.bits(75, 5)
            } else {
                word.word(1)
            };
            let add = if op == 0x811 { word.word(1) } else { 0 };
            indices[destination] = indices[source].shifted(shift, add);
            origins.reset(destination);
        }
        Inst::Native { .. }
            if op == 0xb82
                && word.bits(73, 3) == 5
                && word.bits(78, 2) == 0
                && word.bits(54, 5) < CBUF_COUNT as u32 =>
        {
            let source = word.bits(24, 8) as usize;
            let destination = word.bits(16, 8) as usize;
            let index_value = if source == 255 {
                Indices::one(Congruence {
                    stride: 1 << 31,
                    byte: 0,
                })
            } else {
                indices[source]
            };
            let displacement = word.bits(38, 16) as i16 as i32 as u32;
            for part in 0..2 {
                if destination + part < 255 {
                    indices.reset(destination + part);
                    origins.reset(destination + part);
                    origins[destination + part].1 = index_value.iter().any(|c| c.stride < 8);
                    for candidate in index_value.iter() {
                        if candidate.stride >= 8 {
                            origins[destination + part].insert(Origin {
                                bank: word.bits(54, 5) as u8,
                                stride: candidate.stride,
                                byte: candidate.byte.wrapping_add(displacement) % candidate.stride,
                                producer: index * 4,
                                part: part as u8,
                                unmodified: true,
                            });
                        }
                    }
                }
            }
        }
        Inst::Native { .. } if matches!(op, 0x381 | 0x981) => {
            let kind = word.bits(73, 3);
            let count = if kind < 4 { 1 } else { 1 << (kind - 4) };
            clear(indices, origins, word.bits(16, 8) as usize, count as usize);
        }
        Inst::Native { .. } if op == 0xb82 => clear(
            indices,
            origins,
            word.bits(16, 8) as usize,
            if word.bits(73, 3) == 5 { 2 } else { 1 },
        ),
        Inst::Native { .. } if matches!(op, 0xab9 | 0xabb) => {}
        Inst::Native { .. } if matches!(op, 0x3a8 | 0x3a9 | 0x9a8) => {
            clear(
                indices,
                origins,
                word.bits(16, 8) as usize,
                if matches!(word.bits(73, 3), 2 | 5) {
                    2
                } else {
                    1
                },
            );
        }
        Inst::Native { .. } if matches!(op, 0x98e | 0x3a1) => {}
        Inst::Native { .. }
            if matches!(
                op,
                0x230
                    | 0x430
                    | 0x630
                    | 0x231
                    | 0x431
                    | 0x631
                    | 0x831
                    | 0xa31
                    | 0x232
                    | 0x832
                    | 0xa32
                    | 0x240
                    | 0x840
            ) =>
        {
            clear(indices, origins, word.bits(16, 8) as usize, 1);
        }
        Inst::Native { .. } if matches!(op, 0x983 | 0x984) => {
            let kind = word.bits(73, 3);
            clear(
                indices,
                origins,
                word.bits(16, 8) as usize,
                if kind < 4 { 1 } else { 1 << (kind - 4) },
            );
        }
        Inst::Native { .. } if op == 0x83b => {
            clear(
                indices,
                origins,
                word.bits(16, 8) as usize,
                1 << word.bits(72, 2),
            );
        }
        Inst::Native { .. } if matches!(op, 0x81c | 0x89c) => {
            for bit in [81, 84] {
                let target = word.bits(bit, 3) as usize;
                if target < 7 {
                    carries[usize::from(op == 0x89c)].reset(target);
                }
            }
        }
        Inst::Native { .. } if op == 0x3c4 => {
            uniform.reset(word.bits(16, 6) as usize);
        }
        Inst::Native { .. }
            if matches!(
                op,
                0x291 | 0x891 | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4 | 0x8a4
            ) =>
        {
            uniform.reset(word.bits(16, 6) as usize);
        }
        Inst::Native { .. } if matches!(op, 0x806 | 0x886 | 0x589 | 0x989 | 0xf89) => {
            if op == 0x886 {
                uniform.reset(word.bits(16, 6) as usize);
            } else {
                clear(indices, origins, word.bits(16, 8) as usize, 1);
            }
            let predicate = word.bits(81, 3) as usize;
            if predicate < 7 {
                carries[usize::from(op == 0x886)].reset(predicate);
            }
        }
        Inst::SetPred {
            dest,
            second,
            uniform: uniform_predicate,
            ..
        } => {
            for predicate in [*dest, *second] {
                if predicate < 7 {
                    carries[usize::from(*uniform_predicate)].reset(usize::from(predicate));
                }
            }
        }
        Inst::R2p { mask, .. } => {
            for predicate in 0..7 {
                if mask & (1 << predicate) != 0 {
                    carries[0].reset(predicate);
                }
            }
        }
        Inst::P2r {
            dest,
            uniform: true,
            ..
        }
        | Inst::Prmt {
            dest,
            uniform: true,
            ..
        } => {
            uniform.reset(usize::from(*dest));
        }
        Inst::P2r { dest, .. }
        | Inst::Prmt { dest, .. }
        | Inst::Swz { dest, .. }
        | Inst::Shuffle { dest, .. }
        | Inst::Ipa { dest, .. }
        | Inst::Transpose { dest, .. } => {
            clear(indices, origins, usize::from(*dest), 1);
        }
        Inst::Local { store: true, .. }
        | Inst::Mem { store: true, .. }
        | Inst::AttrStore { .. } => {}
        Inst::Local { data, words, .. } | Inst::Mem { data, words, .. } => {
            clear(indices, origins, usize::from(*data), usize::from(*words));
        }
        Inst::AttrLoad { dest, count, .. } => {
            clear(indices, origins, usize::from(*dest), usize::from(*count));
        }
        Inst::Native { .. } if op == 0x923 => {
            clear(indices, origins, word.bits(16, 8) as usize, 1);
        }
        Inst::Native { .. } if op == 0x927 => {}
        Inst::Plop { dest, .. } => {
            if *dest < 7 {
                carries[0].reset(usize::from(*dest));
            }
        }
        Inst::Alu {
            dest: crate::decode::Dest::Reg(register),
            ..
        }
        | Inst::Sel {
            dest: crate::decode::Dest::Reg(register),
            ..
        }
        | Inst::Special {
            dest: crate::decode::Dest::Reg(register),
            ..
        } => clear(indices, origins, usize::from(*register), 1),
        Inst::Alu {
            dest: crate::decode::Dest::Ur(register),
            ..
        }
        | Inst::Sel {
            dest: crate::decode::Dest::Ur(register),
            ..
        }
        | Inst::Special {
            dest: crate::decode::Dest::Ur(register),
            ..
        } => {
            uniform.reset(usize::from(*register));
        }
        Inst::Native { .. }
            if matches!(
                op,
                0x210
                    | 0x810
                    | 0xa10
                    | 0xc10
                    | 0x211
                    | 0x811
                    | 0xa11
                    | 0xc11
                    | 0x212
                    | 0x812
                    | 0xa12
                    | 0xc12
                    | 0x224
                    | 0x424
                    | 0x624
                    | 0x824
                    | 0xa24
                    | 0xc24
                    | 0xe24
                    | 0x227
                    | 0x827
                    | 0xa27
                    | 0x209
                    | 0x809
                    | 0xa09
                    | 0xc09
                    | 0x219
                    | 0x419
                    | 0x819
                    | 0xa19
                    | 0xc19
            ) =>
        {
            clear(indices, origins, word.bits(16, 8) as usize, 1)
        }
        Inst::Native { .. } if matches!(op, 0x225 | 0x625 | 0x825 | 0x23c) => {
            clear(indices, origins, word.bits(16, 8) as usize, 2)
        }
        Inst::Native { .. }
            if matches!(
                op,
                0x290
                    | 0x890
                    | 0x291
                    | 0x891
                    | 0x292
                    | 0x892
                    | 0x299
                    | 0x499
                    | 0x899
                    | 0x2a4
                    | 0x4a4
                    | 0x8a4
                    | 0x2a5
                    | 0x8a5
                    | 0x3c2
                    | 0x3c4
                    | 0x386
                    | 0x986
                    | 0x387
                    | 0x388
                    | 0x987
                    | 0x988
                    | 0x992
                    | 0x9ab
                    | 0xb1d
                    | 0x91a
                    | 0x9af
            ) => {}
        Inst::Native { .. } if matches!(op, 0x234 | 0x434 | 0x634) => {
            for bit in [word.bits(81, 3), word.bits(84, 3)] {
                if bit < 7 {
                    carries[0].reset(bit as usize);
                }
            }
        }
        Inst::Nop | Inst::Branch { .. } | Inst::Exit { .. } | Inst::Kill { .. } | Inst::Barrier => {
        }
        _ => {
            indices.fill(Indices::default());
            origins.fill(Origins::default());
            uniform.fill(Origins::default());
            *carries = std::array::from_fn(|_| Bank::default());
        }
    }
}

pub(super) fn written_predicates(w: Word, instruction: &Inst) -> [u8; 2] {
    let mut written = [0; 2];
    let set = |out: &mut [u8; 2], uniform: bool, bit: u32| {
        if bit < 7 {
            out[usize::from(uniform)] |= 1 << bit;
        }
    };
    match *instruction {
        Inst::SetPred {
            dest,
            second,
            uniform,
            ..
        } => {
            set(&mut written, uniform, dest.into());
            set(&mut written, uniform, second.into());
        }
        Inst::R2p { mask, .. } => {
            for bit in 0..7 {
                if mask & (1 << bit) != 0 {
                    set(&mut written, false, bit);
                }
            }
        }
        Inst::Match { pred, .. } => set(&mut written, false, pred.into()),
        Inst::Plop { .. } | Inst::Shuffle { .. } | Inst::Vote { .. } | Inst::Native { .. } => {
            let op = w.opcode();
            let uniform = matches!(
                op,
                0x290
                    | 0x890
                    | 0x291
                    | 0x891
                    | 0x292
                    | 0x892
                    | 0x2a4
                    | 0x4a4
                    | 0x8a4
                    | 0x2a5
                    | 0x8a5
                    | 0x886
                    | 0x89c
            );
            match op {
                0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 | 0x211 | 0x811 | 0xa11 | 0xc11
                | 0x291 | 0x891 | 0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x225
                | 0x625 | 0x825 | 0x227 | 0x827 | 0xa27 | 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5 | 0x8a5
                | 0x806 | 0x886 | 0x589 | 0x989 | 0xf89 | 0x3a1 => {
                    set(&mut written, uniform, w.bits(81, 3));
                }
                0x81c | 0x89c | 0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 => {
                    set(&mut written, uniform, w.bits(81, 3));
                    set(&mut written, uniform, w.bits(84, 3));
                }
                0x234 | 0x434 | 0x634 => {
                    set(&mut written, false, w.bits(81, 3));
                    set(&mut written, false, w.bits(84, 3));
                }
                0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x299 | 0x499 | 0x899 | 0xb82 | 0xab9
                | 0xabb | 0x381 | 0x981 | 0x386 | 0x986 | 0xfae | 0x98e | 0x9a8 | 0x3a8 | 0x3a9
                | 0xf8c | 0x38c | 0x38d | 0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988 | 0x83b
                | 0x923 | 0x927 | 0x324 | 0x924 | 0x992 | 0x9ab | 0xb1d | 0x91a | 0x9af | 0x209
                | 0x809 | 0xa09 | 0xc09 | 0x230 | 0x430 | 0x630 | 0x231 | 0x431 | 0x631 | 0x831
                | 0xa31 | 0x232 | 0x832 | 0xa32 | 0x23c | 0x240 | 0x840 | 0x3c2 | 0x3c4 | 0x23a
                | 0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
                | 0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370 | 0xb97 | 0xb9b | 0x593 | 0x59f => {}
                _ => written = [0x7f; 2],
            }
        }
        _ => {}
    }
    written
}

fn clear(indices: &mut Bank<Indices>, origins: &mut Bank<Origins>, register: usize, count: usize) {
    for register in register..register.saturating_add(count).min(255) {
        indices.reset(register);
        origins.reset(register);
    }
}
