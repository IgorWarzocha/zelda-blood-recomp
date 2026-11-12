//! Shader feature facts used by pipeline preflight and creation.
pub(in crate::gpu::game::graphics) fn uses_draw_parameters(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return true;
        }
        if words[at] & 0xffff == 17 && count == 2 && words[at + 1] == 4427 {
            return true;
        }
        at += count;
    }
    false
}

pub(super) fn requires_sample_shading(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return true;
        }
        let decoration = match (words[at] & 0xffff, count) {
            (71, n) if n >= 3 => Some(&words[at + 2..at + count]),
            (72, n) if n >= 4 => Some(&words[at + 3..at + count]),
            _ => None,
        };
        // Sample interpolation, or BuiltIn SampleId / SamplePosition.
        if decoration.is_some_and(|d| {
            d[0] == 17 || (d[0] == 11 && d.get(1).is_some_and(|n| matches!(n, 18 | 19)))
        }) {
            return true;
        }
        at += count;
    }
    false
}

pub(super) fn writes_sample_mask(words: &[u32]) -> bool {
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            return true;
        }
        // OpDecorate BuiltIn SampleMask; conservatively includes input use.
        if words[at] & 0xffff == 71 && count == 4 && words[at + 2] == 11 && words[at + 3] == 20 {
            return true;
        }
        at += count;
    }
    false
}
