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
        if matches!(op, 0x381 | 0x386 | 0x3a8 | 0x3a9 | 0x98e | 0xfae)
            && (word.bits(72, 1) != 0 || op == 0xfae)
        {
            let register = word.bits(24, 8) as usize;
            if let Some((low, high)) = origins
                .get(register)
                .copied()
                .flatten()
                .zip(origins.get(register + 1).copied().flatten())
            {
                if low.producer == high.producer && low.part == 0 && high.part == 1 {
                    roots.push(IndexedGlobalRoot {
                        instruction: index as u32 * 16,
                        bank: low.bank,
                        byte: low.byte,
                        stride: low.stride,
                        access: match op {
                            0x381 | 0xfae => ACCESS_READ,
                            0x386 => ACCESS_WRITE,
                            _ => ACCESS_READ | ACCESS_WRITE,
                        },
                    });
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
                let index_value = indices[source];
                let displacement = word.bits(38, 16) as i16 as i32 as u32;
                let byte = index_value.byte.wrapping_add(displacement) % index_value.stride;
                for part in 0..2 {
                    if destination + part < 255 {
                        indices[destination + part] = UNKNOWN;
                        origins[destination + part] = (source != 255 && index_value.stride >= 8)
                            .then_some(Origin {
                                bank: word.bits(54, 5) as u8,
                                stride: index_value.stride,
                                byte,
                                producer: index,
                                part: part as u8,
                            });
                    }
                }
            }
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
    roots.sort_by_key(|r| (r.instruction, r.bank, r.byte, r.stride, r.access));
    roots.dedup();
    roots
}
