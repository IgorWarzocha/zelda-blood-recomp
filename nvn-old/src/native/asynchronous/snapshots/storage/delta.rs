//! Exact CPU value authority; page dirtiness alone is never a byte-store mask.
use std::ops::Range;

const MAX_RUNS: usize = 65536;
const BLOCK_BYTES: usize = 64;

pub(super) fn changed(previous: &[u8], bytes: &[u8], prior: &[Range<usize>]) -> Vec<Range<usize>> {
    assert_eq!(
        previous.len(),
        bytes.len(),
        "queued CPU delta extent changed"
    );
    let mut merged = Vec::new();
    let mut cursor = 0;
    // Prior authority is sorted and disjoint, including after cache clipping.
    // Comparing its bytes again cannot add authority to this exact union.
    for range in prior {
        if !differences(previous, bytes, cursor..range.start, &mut merged)
            || !append(&mut merged, range.clone())
        {
            return fragmented();
        }
        cursor = range.end;
    }
    if !differences(previous, bytes, cursor..bytes.len(), &mut merged) {
        return fragmented();
    }
    merged
}

fn differences(
    previous: &[u8],
    bytes: &[u8],
    range: Range<usize>,
    merged: &mut Vec<Range<usize>>,
) -> bool {
    let old = &previous[range.clone()];
    let new = &bytes[range.clone()];
    if old == new {
        return true;
    }
    for (block, (old, new)) in old
        .chunks(BLOCK_BYTES)
        .zip(new.chunks(BLOCK_BYTES))
        .enumerate()
    {
        let base = range.start + block * BLOCK_BYTES;
        let mut mask = difference_mask(old, new);
        while mask != 0 {
            let start = mask.trailing_zeros();
            let end = start + (mask >> start).trailing_ones();
            if !append(merged, base + start as usize..base + end as usize) {
                return false;
            }
            // A full-width run ends at bit 64; shifting by it must clear the
            // mask, not wrap the shift and revisit the same changed bytes.
            mask &= u64::MAX.checked_shl(end).unwrap_or(0);
        }
    }
    true
}

/// One bit per unequal byte, including an exact short tail. Safe integer lanes
/// avoid both per-byte branches and an architecture-specific unsafe SIMD path.
fn difference_mask(previous: &[u8], bytes: &[u8]) -> u64 {
    let mut old_words = previous.chunks_exact(8);
    let mut new_words = bytes.chunks_exact(8);
    let mut mask = 0;
    let mut shift = 0;
    for (old, new) in old_words.by_ref().zip(new_words.by_ref()) {
        let different = u64::from_le_bytes(old.try_into().unwrap())
            ^ u64::from_le_bytes(new.try_into().unwrap());
        // Each masked byte is at most 0x7f, so adding 0x7f cannot carry into
        // its neighbour. Its high bit, OR the original high bit, means != 0.
        const LOW: u64 = 0x7f7f_7f7f_7f7f_7f7f;
        const HIGH: u64 = 0x8080_8080_8080_8080;
        let nonzero = (((different & LOW).wrapping_add(LOW) | different) & HIGH) >> 7;
        // Gather the eight 0/1 byte lanes into distinct bits of the top byte.
        let packed = nonzero.wrapping_mul(0x0102_0408_1020_4080) >> 56;
        mask |= packed << shift;
        shift += 8;
    }
    for (&old, &new) in old_words.remainder().iter().zip(new_words.remainder()) {
        mask |= u64::from(old != new) << shift;
        shift += 1;
    }
    mask
}

fn append(merged: &mut Vec<Range<usize>>, range: Range<usize>) -> bool {
    if let Some(last) = merged.last_mut().filter(|r| range.start <= r.end) {
        last.end = last.end.max(range.end);
    } else {
        merged.push(range);
    }
    // Ordered future ranges cannot bridge any earlier gap. The run count can
    // no longer shrink, so stop before allocating/sorting an unbounded delta.
    merged.len() <= MAX_RUNS
}

fn fragmented() -> Vec<Range<usize>> {
    static FRAGMENTED: std::sync::Once = std::sync::Once::new();
    FRAGMENTED.call_once(|| eprintln!("nvn: queued CPU delta fragmentation exceeds 65536 exact runs; no widened CPU overwrite authority, ordinary GPU ownership retained"));
    Vec::new()
}
