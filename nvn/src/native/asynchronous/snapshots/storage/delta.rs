//! Exact CPU value authority; page dirtiness alone is never a byte-store mask.
use std::ops::Range;

const MAX_RUNS: usize = 65536;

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
    let mut start = None;
    for (i, (&old, &new)) in old.iter().zip(new).enumerate() {
        if old != new {
            start.get_or_insert(range.start + i);
        } else if let Some(lo) = start.take() {
            if !append(merged, lo..range.start + i) {
                return false;
            }
        }
    }
    start.is_none_or(|lo| append(merged, lo..range.end))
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
