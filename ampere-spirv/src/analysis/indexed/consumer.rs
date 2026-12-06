//! Complete consumer addresses, distinct from candidate discovery and transfer.
use super::*;

pub(super) struct Facts {
    pub driver: DriverLayout,
    pub roots: Vec<IndexedGlobalRoot>,
    pub image_handles: Vec<ImageHandleSource>,
    pub unresolved: u32,
    pub covered: Vec<u32>,
    /// `(instruction, ssbo_slot, direct_ur_base)` before slot deduplication.
    pub ssbo_targets: Vec<(u32, u8, bool)>,
}

impl Facts {
    pub(super) fn new(driver: DriverLayout) -> Self {
        Self {
            driver,
            roots: Vec::new(),
            image_handles: Vec::new(),
            unresolved: 0,
            covered: Vec::new(),
            ssbo_targets: Vec::new(),
        }
    }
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
    uniform: &Bank<Origins>,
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
    let instruction = index as u32 * 16;
    if op != 0xfae && !input.0.is_empty() {
        let storage_start = facts.driver.storage_start();
        let max_slots = u32::from(facts.driver.storage_buffers.min(16));
        let mut slot: Option<u8> = None;
        let mut single_ssbo = true;
        for o in &input.0 {
            if o.bank != 0
                || o.stride != (1 << 31)
                || o.path.depth != 0
                || o.byte < storage_start
                || !(o.byte - storage_start).is_multiple_of(16)
            {
                single_ssbo = false;
                break;
            }
            let s = (o.byte - storage_start) / 16;
            if s >= max_slots {
                single_ssbo = false;
                break;
            }
            let s = s as u8;
            match slot {
                None => slot = Some(s),
                Some(prev) if prev == s => {}
                Some(_) => {
                    single_ssbo = false;
                    break;
                }
            }
        }
        if single_ssbo && let Some(s) = slot {
            let expected_byte = storage_start + u32::from(s) * 16;
            let ur_reg = match op {
                0x981 | 0x986
                    if word.bits(76, 1) == 0
                        && word.bits(72, 1) != 0
                        && (word.bits(90, 1) == 0 || word.bits(24, 8) == 255) =>
                {
                    Some(word.bits(if op == 0x986 { 64 } else { 32 }, 6) as usize)
                }
                0x9a8 | 0x98e
                    if (op == 0x9a8 || (word.bits(24, 8) == 255 && word.bits(91, 1) != 0))
                        && word.bits(72, 1) != 0 =>
                {
                    Some(word.bits(64, 6) as usize)
                }
                _ => None,
            };
            let direct_ur_base = ur_reg.is_some_and(|ur| {
                let ur_origins = pair(uniform, ur);
                !ur_origins.1
                    && ur_origins.0.len() == 1
                    && ur_origins.0[0].bank == 0
                    && ur_origins.0[0].stride == (1 << 31)
                    && ur_origins.0[0].path.depth == 0
                    && ur_origins.0[0].byte == expected_byte
                    && ur_origins.0[0].delta == Some(GlobalDisplacement::constant(0))
            });
            facts.ssbo_targets.push((instruction, s, direct_ur_base));
        }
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
