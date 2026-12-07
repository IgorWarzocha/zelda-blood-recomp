//! SSBO base pointer consumer recording for Direct BDA lowering.
use super::*;

pub(super) struct Facts {
    pub driver: DriverLayout,
    /// `(instruction, ssbo_slot, direct_ur_base)` before slot deduplication.
    pub ssbo_targets: Vec<(u32, u8, bool)>,
}

impl Facts {
    pub(super) fn new(driver: DriverLayout) -> Self {
        Self {
            driver,
            ssbo_targets: Vec::new(),
        }
    }
}

pub(super) fn record(
    index: usize,
    word: Word,
    input: &Origins,
    uniform: &Bank<Origins>,
    facts: &mut Facts,
) {
    let op = word.opcode();
    if op == 0xfae
        || input.0.is_empty()
        || !matches!(
            op,
            0x381 | 0x386 | 0x981 | 0x986 | 0x3a8 | 0x3a9 | 0x9a8 | 0x98e
        )
    {
        return;
    }
    let instruction = index as u32 * 16;
    let storage_start = facts.driver.storage_start();
    let max_slots = u32::from(facts.driver.storage_buffers.min(16));
    let mut slot: Option<u8> = None;
    for o in &input.0 {
        if o.bank != 0
            || o.stride != (1 << 31)
            || o.byte < storage_start
            || !(o.byte - storage_start).is_multiple_of(16)
        {
            return;
        }
        let s = (o.byte - storage_start) / 16;
        if s >= max_slots {
            return;
        }
        let s = s as u8;
        match slot {
            None => slot = Some(s),
            Some(prev) if prev == s => {}
            Some(_) => return,
        }
    }
    let Some(s) = slot else {
        return;
    };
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
            && ur_origins.0[0].byte == expected_byte
            && ur_origins.0[0].unmodified
    });
    facts.ssbo_targets.push((instruction, s, direct_ur_base));
}
