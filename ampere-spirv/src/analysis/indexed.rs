//! Proven byte-index congruences for CB64 pointer tables. Candidate expansion
//! belongs to the actual queued constant-bank view, never a guest RAM scan.
use super::*;
use crate::instruction::Word;
mod arithmetic;
mod facts;
mod flow;
use facts::{Indices, Origins};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Congruence {
    stride: u32,
    byte: u32,
}
const UNKNOWN: Congruence = Congruence { stride: 1, byte: 0 };
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Origin {
    bank: u8,
    stride: u32,
    byte: u32,
    producer: usize,
    part: u8,
    path: PointerPath,
    delta: Option<i64>,
}

pub(super) fn roots(words: &[Word], instructions: &[Inst]) -> Vec<IndexedGlobalRoot> {
    if !words.iter().any(|word| {
        matches!(
            word.opcode(),
            0x381 | 0x386 | 0x981 | 0x986 | 0x3a8 | 0x3a9 | 0x9a8 | 0x98e | 0xfae
        )
    }) {
        return Vec::new();
    }
    let mut roots = Vec::new();
    flow::analyze(words, instructions, &mut roots);
    roots.sort_by_key(|r| (r.instruction, r.bank, r.byte, r.stride, r.access, r.path));
    roots.dedup();
    roots
}

fn step(
    index: usize,
    words: &[Word],
    instructions: &[Inst],
    state: &mut flow::State,
    roots: &mut Vec<IndexedGlobalRoot>,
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
    let input = arithmetic::address(word, origins, uniform);
    if matches!(
        op,
        0x381 | 0x386 | 0x981 | 0x986 | 0x3a8 | 0x3a9 | 0x9a8 | 0x98e | 0xfae
    ) {
        for low in &input.0 {
            roots.push(IndexedGlobalRoot {
                instruction: index as u32 * 16,
                bank: low.bank,
                byte: low.byte,
                stride: low.stride,
                path: low.path,
                access: match op {
                    0x381 | 0x981 | 0xfae => ACCESS_READ,
                    0x386 | 0x986 => ACCESS_WRITE,
                    _ => ACCESS_READ | ACCESS_WRITE,
                },
            });
        }
    }
    if arithmetic::transfer(word, index, origins, uniform, carries) {
        if !matches!(
            op,
            0xab9 | 0xabb | 0x290 | 0x890 | 0x3c2 | 0xc82 | 0x2a5 | 0x8a5
        ) {
            indices[word.bits(16, 8) as usize] = Indices::default();
            if matches!(op, 0x225 | 0x825) {
                indices[(word.bits(16, 8) as usize + 1).min(255)] = Indices::default();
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
                carries[usize::from(uniform_predicate)][target].clear();
            }
        }
    }
    match instruction {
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
            let base = indices[source].0.first().copied().unwrap_or(UNKNOWN);
            let stride = base
                .stride
                .checked_shl(shift)
                .filter(|&s| s != 0)
                .unwrap_or(1 << 31);
            let add = if op == 0x811 { word.word(1) } else { 0 };
            indices[destination] = Indices::one(Congruence {
                stride,
                byte: base.byte.wrapping_shl(shift).wrapping_add(add) % stride,
            });
            origins[destination].clear();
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
                indices[source].clone()
            };
            let displacement = word.bits(38, 16) as i16 as i32 as u32;
            for part in 0..2 {
                if destination + part < 255 {
                    indices[destination + part] = Indices::default();
                    origins[destination + part].clear();
                    for candidate in &index_value.0 {
                        if candidate.stride >= 8 {
                            origins[destination + part].insert(Origin {
                                bank: word.bits(54, 5) as u8,
                                stride: candidate.stride,
                                byte: candidate.byte.wrapping_add(displacement) % candidate.stride,
                                producer: index * 4,
                                part: part as u8,
                                path: PointerPath::default(),
                                delta: Some(0),
                            });
                        }
                    }
                }
            }
        }
        Inst::Native { .. } if matches!(op, 0x381 | 0x981) => {
            let kind = word.bits(73, 3);
            let count = if kind < 4 { 1 } else { 1 << (kind - 4) };
            let destination = word.bits(16, 8) as usize;
            clear(indices, origins, destination, count as usize);
            for origin in input.0.into_iter().filter(|_| matches!(kind, 5 | 6)) {
                for pair_index in 0..count / 2 {
                    let offset = ((word.word(1) as i32) >> 8).checked_add(pair_index as i32 * 8);
                    let path = offset
                        .and_then(|offset| origin.delta?.checked_add(i64::from(offset)))
                        .and_then(|offset| i32::try_from(offset).ok())
                        .and_then(|offset| origin.path.pushed(offset));
                    if let Some(path) = path {
                        for part in 0..2 {
                            let register = destination + pair_index as usize * 2 + part;
                            if register < 255 {
                                origins[register].insert(Origin {
                                    path,
                                    part: part as u8,
                                    producer: index * 4 + pair_index as usize,
                                    delta: Some(0),
                                    ..origin
                                });
                            }
                        }
                    }
                }
            }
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
        Inst::Native { .. } if op == 0x98e => {}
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
                    carries[usize::from(op == 0x89c)][target].clear();
                }
            }
        }
        Inst::Native { .. } if op == 0x3c4 => {
            uniform[word.bits(16, 6) as usize].clear();
        }
        Inst::Native { .. }
            if matches!(
                op,
                0x291 | 0x891 | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4 | 0x4a4 | 0x8a4
            ) =>
        {
            uniform[word.bits(16, 6) as usize].clear();
        }
        Inst::Native { .. } if matches!(op, 0x806 | 0x886 | 0x589 | 0x989 | 0xf89) => {
            if op == 0x886 {
                uniform[word.bits(16, 6) as usize].clear();
            } else {
                clear(indices, origins, word.bits(16, 8) as usize, 1);
            }
            let predicate = word.bits(81, 3) as usize;
            if predicate < 7 {
                carries[usize::from(op == 0x886)][predicate].clear();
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
                    carries[usize::from(*uniform_predicate)][usize::from(predicate)].clear();
                }
            }
        }
        Inst::R2p { mask, .. } => {
            for predicate in 0..7 {
                if mask & (1 << predicate) != 0 {
                    carries[0][predicate].clear();
                }
            }
        }
        Inst::P2r {
            dest,
            uniform: true,
            ..
        } => {
            uniform[usize::from(*dest)].clear();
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
        Inst::Plop { dest, .. } => {
            if *dest < 7 {
                carries[0][usize::from(*dest)].clear();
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
            uniform[usize::from(*register)].clear();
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
        Inst::Nop | Inst::Branch { .. } | Inst::Exit { .. } | Inst::Kill { .. } | Inst::Barrier => {
        }
        // Unknown writers erase facts, including possible secondary/vector
        // destinations. Partial knowledge must never become stale proof.
        _ => {
            indices.fill(Indices::default());
            origins.fill(Origins::default());
            uniform.fill(Origins::default());
            *carries = std::array::from_fn(|_| std::array::from_fn(|_| Origins::default()));
        }
    }
}

fn clear(
    indices: &mut [Indices; 256],
    origins: &mut [Origins; 256],
    register: usize,
    count: usize,
) {
    for register in register..register.saturating_add(count).min(255) {
        indices[register] = Indices::default();
        origins[register].clear();
    }
}

fn pair(origins: &[Origins; 256], register: usize) -> Origins {
    let mut result = Origins::default();
    let (Some(lows), Some(highs)) = (origins.get(register), origins.get(register + 1)) else {
        return result;
    };
    for &low in &lows.0 {
        for &high in &highs.0 {
            if low.part == 0
                && high.part == 1
                && low.bank == high.bank
                && low.stride == high.stride
                && low.byte == high.byte
                && low.path == high.path
                && low.producer == high.producer
            {
                result.insert(Origin {
                    delta: if low.delta == high.delta {
                        low.delta
                    } else {
                        None
                    },
                    ..low
                });
            }
        }
    }
    result
}
