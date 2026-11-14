//! Select admission code shape by the lookup CFG that emission would duplicate.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Strategy {
    Inline,
    Outlined,
}

pub(super) fn select(guest: &Guest) -> Strategy {
    if guest.stage != Stage::Compute {
        return Strategy::Inline;
    }
    let lookups: usize = guest
        .words
        .iter()
        .map(|word| match word.opcode() {
            0x381 | 0x981 | 0x386 | 0x986 => {
                let kind = word.bits(73, 3);
                if matches!(kind, 5 | 6) {
                    // native_global emits a whole-vector probe AND every scalar
                    // fallback probe, even though only one path executes.
                    1 + (1 << (kind - 4))
                } else {
                    1
                }
            }
            // LDGSTS probes the complete copy and retains four scalar fallbacks.
            0xfae => 5,
            0x98e | 0x9a8 | 0x3a8 | 0x3a9 => 1,
            _ => 0,
        })
        .sum();
    // Repeated searches share their loop and invocation-local cache in a
    // helper, keeping directory-search SSA out of the guest dispatch loop.
    match lookups {
        0..48 => Strategy::Inline,
        _ => Strategy::Outlined,
    }
}
