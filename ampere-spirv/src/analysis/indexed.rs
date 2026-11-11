//! Proven byte-index congruences for CB64 pointer tables. Candidate expansion
//! belongs to the actual queued constant-bank view, never a guest RAM scan.
use super::*;
use crate::instruction::Word;

#[derive(Clone, Copy)]
struct Congruence {
    stride: u32,
    byte: u32,
}
const UNKNOWN: Congruence = Congruence { stride: 1, byte: 0 };
#[derive(Clone, Copy)]
struct Origin {
    bank: u8,
    stride: u32,
    byte: u32,
    producer: usize,
    part: u8,
    path: PointerPath,
}

pub(super) fn roots(words: &[Word], instructions: &[Inst]) -> Vec<IndexedGlobalRoot> {
    let mut roots = Vec::new();
    let mut indices = [UNKNOWN; 256];
    let mut origins: [Option<Origin>; 256] = [None; 256];
    // Dispatcher implementation leaders are not source CFG boundaries: one
    // indirect branch makes that emitter split every instruction. Retain local
    // producer/consumer candidates, without asserting complete indirect closure.
    let mut leaders = std::collections::BTreeSet::from([0]);
    for (index, instruction) in instructions.iter().enumerate() {
        match instruction {
            Inst::Branch { target, .. } => {
                leaders.insert(*target);
                leaders.insert(index + 1);
            }
            Inst::Indirect { .. } | Inst::Exit { .. } | Inst::Kill { .. } => {
                leaders.insert(index + 1);
            }
            _ => {}
        }
    }
    for (index, instruction) in instructions.iter().enumerate() {
        if leaders.contains(&index) {
            indices.fill(UNKNOWN);
            origins.fill(None);
        }
        let word = words[index];
        let op = word.opcode();
        let input = pair(&origins, word.bits(24, 8) as usize);
        if matches!(op, 0x381 | 0x386 | 0x3a8 | 0x3a9 | 0x98e | 0xfae)
            && (word.bits(72, 1) != 0 || op == 0xfae)
        {
            if let Some(low) = input {
                roots.push(IndexedGlobalRoot {
                    instruction: index as u32 * 16,
                    bank: low.bank,
                    byte: low.byte,
                    stride: low.stride,
                    path: low.path,
                    access: match op {
                        0x381 | 0xfae => ACCESS_READ,
                        0x386 => ACCESS_WRITE,
                        _ => ACCESS_READ | ACCESS_WRITE,
                    },
                });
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
                let base = indices[source];
                let stride = base
                    .stride
                    .checked_shl(shift)
                    .filter(|&s| s != 0)
                    .unwrap_or(1 << 31);
                let add = if op == 0x811 { word.word(1) } else { 0 };
                indices[destination] = Congruence {
                    stride,
                    byte: base.byte.wrapping_shl(shift).wrapping_add(add) % stride,
                };
                origins[destination] = None;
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
                    Congruence {
                        stride: 1 << 31,
                        byte: 0,
                    }
                } else {
                    indices[source]
                };
                let displacement = word.bits(38, 16) as i16 as i32 as u32;
                let byte = index_value.byte.wrapping_add(displacement) % index_value.stride;
                for part in 0..2 {
                    if destination + part < 255 {
                        indices[destination + part] = UNKNOWN;
                        origins[destination + part] = (index_value.stride >= 8).then_some(Origin {
                            bank: word.bits(54, 5) as u8,
                            stride: index_value.stride,
                            byte,
                            producer: index * 4,
                            part: part as u8,
                            path: PointerPath::default(),
                        });
                    }
                }
            }
            Inst::Native { .. } if op == 0x381 => {
                let kind = word.bits(73, 3);
                let count = if kind < 4 { 1 } else { 1 << (kind - 4) };
                let destination = word.bits(16, 8) as usize;
                clear(&mut indices, &mut origins, destination, count as usize);
                if let Some(origin) =
                    input.filter(|_| word.bits(72, 1) != 0 && matches!(kind, 5 | 6))
                {
                    for pair_index in 0..count / 2 {
                        let offset =
                            ((word.word(1) as i32) >> 8).checked_add(pair_index as i32 * 8);
                        let path = offset.and_then(|offset| origin.path.pushed(offset));
                        if let Some(path) = path {
                            for part in 0..2 {
                                let register = destination + pair_index as usize * 2 + part;
                                if register < 255 {
                                    origins[register] = Some(Origin {
                                        path,
                                        part: part as u8,
                                        producer: index * 4 + pair_index as usize,
                                        ..origin
                                    });
                                }
                            }
                        }
                    }
                }
            }
            Inst::Native { .. } if op == 0xb82 => clear(
                &mut indices,
                &mut origins,
                word.bits(16, 8) as usize,
                if word.bits(73, 3) == 5 { 2 } else { 1 },
            ),
            Inst::Native { .. } if matches!(op, 0xab9 | 0xabb) => {}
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
            } => clear(&mut indices, &mut origins, usize::from(*register), 1),
            Inst::Alu {
                dest: crate::decode::Dest::Ur(_),
                ..
            }
            | Inst::Sel {
                dest: crate::decode::Dest::Ur(_),
                ..
            }
            | Inst::Special {
                dest: crate::decode::Dest::Ur(_),
                ..
            } => {}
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
                clear(&mut indices, &mut origins, word.bits(16, 8) as usize, 1)
            }
            Inst::Native { .. } if matches!(op, 0x225 | 0x625 | 0x825 | 0x23c) => {
                clear(&mut indices, &mut origins, word.bits(16, 8) as usize, 2)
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
            Inst::Nop
            | Inst::SetPred { .. }
            | Inst::Plop { .. }
            | Inst::Branch { .. }
            | Inst::Exit { .. }
            | Inst::Kill { .. }
            | Inst::Barrier => {}
            // Unknown writers erase facts, including possible secondary/vector
            // destinations. Partial knowledge must never become stale proof.
            _ => {
                indices.fill(UNKNOWN);
                origins.fill(None);
            }
        }
    }
    roots.sort_by_key(|r| (r.instruction, r.bank, r.byte, r.stride, r.access, r.path));
    roots.dedup();
    roots
}

fn clear(
    indices: &mut [Congruence; 256],
    origins: &mut [Option<Origin>; 256],
    register: usize,
    count: usize,
) {
    for register in register..register.saturating_add(count).min(255) {
        indices[register] = UNKNOWN;
        origins[register] = None;
    }
}

fn pair(origins: &[Option<Origin>; 256], register: usize) -> Option<Origin> {
    let low = origins.get(register).copied().flatten()?;
    let high = origins.get(register + 1).copied().flatten()?;
    (low.part == 0
        && high.part == 1
        && low.bank == high.bank
        && low.stride == high.stride
        && low.byte == high.byte
        && low.path == high.path
        && low.producer == high.producer)
        .then_some(low)
}
