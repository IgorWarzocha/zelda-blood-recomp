//! Complete consumer addresses, distinct from candidate discovery and transfer.
use super::*;

#[derive(Default)]
pub(super) struct Facts {
    pub roots: Vec<IndexedGlobalRoot>,
    pub image_handles: Vec<ImageHandleSource>,
    pub unresolved: u32,
    pub covered: Vec<u32>,
}

pub(in super::super) fn extent(word: Word, delta: Option<GlobalDisplacement>) -> GlobalExtent {
    let op = word.opcode();
    let offset = if op == 0xfae {
        i64::from((word.bits(32, 12) as i32) << 20 >> 20)
    } else {
        i64::from(word.word(1) as i32 >> 8)
    };
    let kind = word.bits(73, 3);
    let bytes = if op == 0xfae {
        16
    } else if matches!(op, 0x381 | 0x386 | 0x981 | 0x986) {
        if kind < 2 {
            1
        } else if kind < 4 {
            2
        } else {
            4 << (kind - 4)
        }
    } else if matches!(kind, 2 | 5) {
        8
    } else {
        4
    };
    GlobalExtent {
        displacement: delta.and_then(|delta| delta.shifted(offset)),
        bytes,
    }
}

pub(super) fn record(
    index: usize,
    word: Word,
    input: &Origins,
    scalars: &scalars::State,
    opaque: bool,
    facts: &mut Facts,
) {
    let op = word.opcode();
    if !matches!(
        op,
        0x381 | 0x386 | 0x981 | 0x986 | 0x3a8 | 0x3a9 | 0x9a8 | 0x98e | 0xfae
    ) {
        return;
    }
    let access = match op {
        0x381 | 0x981 | 0xfae => ACCESS_READ,
        0x386 | 0x986 => ACCESS_WRITE,
        _ => ACCESS_READ | ACCESS_WRITE,
    };
    if input.1
        || input.0.is_empty()
        || input
            .0
            .iter()
            .any(|o| extent(word, o.delta.clone()).displacement.is_none())
    {
        facts.unresolved |= access;
    } else if !opaque {
        // An opaque enclosure clips declared bounds only. Keep the original
        // may-candidates for independent admission beyond those bounds.
        facts.covered.push(index as u32 * 16);
    }
    for low in &input.0 {
        let mut extent = extent(word, low.delta.clone());
        if let Some(displacement) = &mut extent.displacement {
            for index in 0..displacement.terms.len() {
                let term = &displacement.terms[index];
                let filtered = scalars.consumer_term(
                    term.clone(),
                    crate::decode::Guard {
                        slot: word.bits(12, 3) as u8,
                        negate: word.bits(15, 1) != 0,
                        uniform: false,
                    },
                );
                if filtered.runtime_identity() != term.runtime_identity() {
                    displacement.terms.replace(index, filtered);
                }
            }
        }
        facts.roots.push(IndexedGlobalRoot {
            instruction: index as u32 * 16,
            bank: low.bank,
            byte: low.byte,
            stride: low.stride,
            path: low.path,
            access,
            extent,
        });
    }
}

pub(super) fn load(
    index: usize,
    word: Word,
    input: Origins,
    indices: &mut Bank<Indices>,
    origins: &mut Bank<Origins>,
) {
    let kind = word.bits(73, 3);
    let count = if kind < 4 { 1 } else { 1 << (kind - 4) };
    let destination = word.bits(16, 8) as usize;
    for register in destination..(destination + count as usize).min(255) {
        indices.reset(register);
        origins.reset(register);
    }
    if !matches!(kind, 5 | 6) {
        return;
    }
    for pair_index in 0..count / 2 {
        let mut result = Origins::empty();
        result.1 = input.1 || input.0.is_empty();
        for origin in &input.0 {
            let path = extent(word, origin.delta.clone())
                .displacement
                .filter(|r| r.terms.is_empty())
                .and_then(|r| r.constant.checked_add(i64::from(pair_index * 8)))
                .and_then(|offset| i32::try_from(offset).ok())
                .and_then(|offset| origin.path.pushed(offset));
            if let Some(path) = path {
                result.insert(Origin {
                    path,
                    part: 0,
                    producer: index * 4 + pair_index as usize,
                    delta: Some(GlobalDisplacement::constant(0)),
                    ..origin.clone()
                });
            } else {
                result.1 = true;
            }
        }
        for part in 0..2 {
            let register = destination + pair_index as usize * 2 + part;
            if register < 255 {
                let mut value = result.clone();
                for origin in &mut value.0 {
                    origin.part = part as u8;
                }
                origins[register] = value;
            }
        }
    }
}
