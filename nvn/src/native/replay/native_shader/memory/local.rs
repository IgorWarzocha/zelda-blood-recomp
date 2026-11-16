//! Fresh local bank operands, never queued guest memory or a previous verdict.
use super::*;

pub(super) fn owned(info: n::ProgramInfo, bank: u8) -> bool {
    match bank {
        0 | 1 => true,
        2 => info.stage != n::Stage::Compute,
        17 => info.stage != n::Stage::Geometry,
        _ => false,
    }
}

pub(super) fn pointer(
    executor: &Executor,
    source: &n::Source,
    info: n::ProgramInfo,
    banks: &mut Banks,
    groups: Option<[u32; 3]>,
    bank: u8,
    byte: u32,
) -> Result<Option<u64>, Error> {
    let Some(high) = byte.checked_add(4).filter(|_| byte.is_multiple_of(4)) else {
        return Ok(None);
    };
    let mut word = |byte| {
        if bank == 0 && info.stage == n::Stage::Compute && (4..16).contains(&byte) {
            Ok(groups.and_then(|groups| groups.get((byte as usize - 4) / 4).copied()))
        } else {
            banks.word(executor, source, bank, byte)
        }
    };
    // Preserve low-before-high error order, and still evaluate the high word
    // when the low word is unavailable, exactly as the general CB32 path does.
    let low = word(byte)?;
    let high = word(high)?;
    Ok(low
        .zip(high)
        .map(|(low, high)| u64::from(low) | u64::from(high) << 32))
}
