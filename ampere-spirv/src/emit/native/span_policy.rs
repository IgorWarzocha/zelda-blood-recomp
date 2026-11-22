//! Hinted misses are stateless; unhinted accesses retain adaptive lookup policy.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Strategy {
    Inline,
    Outlined,
    Cached,
}

/// Partition emitted global probe shapes using the original source analysis.
/// A hint is only a preferred interval, never proof of a runtime address. Both
/// plans retain complete bounds/permission lookup and the original fault site.
pub(super) fn select(guest: &Guest, hints: &root_hints::Hints) -> [Strategy; 2] {
    let mut calls = [0usize; 2];
    for (index, word) in guest.words.iter().enumerate() {
        match word.opcode() {
            0x381 | 0x981 | 0x386 | 0x986 => {
                let kind = word.bits(73, 3);
                let words = if kind < 4 { 1 } else { 1 << (kind - 4) };
                let bytes = if kind < 2 {
                    1
                } else if kind < 4 {
                    2
                } else {
                    4
                };
                let access = if matches!(word.opcode(), 0x386 | 0x986) {
                    ACCESS_WRITE
                } else {
                    ACCESS_READ
                };
                let mut probe = |bytes, count| {
                    let hinted = hints.planned(index as u32 * 16, bytes, access);
                    calls[usize::from(hinted)] += count;
                };
                if words > 1 {
                    probe(bytes * words, 1);
                }
                // A vector retains its complete scalar fallback, but only one
                // arm executes. Each arm uses its own full-width admission.
                probe(bytes, words as usize);
            }
            // These distinct operation classes keep their established policy.
            // If emission finds an original hint, its miss is still stateless.
            0xfae => calls[0] += 5,
            0x98e | 0x9a8 | 0x3a8 | 0x3a9 => calls[0] += 1,
            _ => {}
        }
    }
    let ordinary = match calls[0] {
        0..5 => Strategy::Inline,
        5..48 => Strategy::Outlined,
        _ => Strategy::Cached,
    };
    let hinted = if calls[1] < 5 {
        Strategy::Inline
    } else {
        Strategy::Outlined
    };
    [ordinary, hinted]
}
