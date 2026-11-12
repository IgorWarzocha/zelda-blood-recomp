//! Exact CPU value authority; page dirtiness alone is never a byte-store mask.
pub(super) fn changed(
    previous: &[u8],
    bytes: &[u8],
    prior: &[std::ops::Range<usize>],
) -> Vec<std::ops::Range<usize>> {
    let mut changed = prior.to_vec();
    let mut start = None;
    for (i, (&old, &new)) in previous.iter().zip(bytes).enumerate() {
        if old != new {
            start.get_or_insert(i);
        } else if let Some(lo) = start.take() {
            changed.push(lo..i);
        }
    }
    if let Some(lo) = start {
        changed.push(lo..bytes.len());
    }
    changed.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
    for range in changed {
        if let Some(last) = merged.last_mut().filter(|r| range.start <= r.end) {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    if merged.len() > 65536 {
        static FRAGMENTED: std::sync::Once = std::sync::Once::new();
        FRAGMENTED.call_once(|| eprintln!("nvn: queued CPU delta fragmentation exceeds 65536 exact runs; no widened CPU overwrite authority, ordinary GPU ownership retained"));
        merged.clear();
    }
    merged
}
