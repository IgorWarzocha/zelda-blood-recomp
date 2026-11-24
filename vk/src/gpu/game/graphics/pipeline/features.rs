//! One admission walk collects the shader facts pipeline creation used to scan
//! for separately: draw parameters, sample shading, sample mask, and primitive rate.
#[derive(Clone, Copy)]
pub(super) struct StageFacts {
    pub draw_parameters: bool,
    pub sample_shading: bool,
    pub sample_mask: bool,
    pub primitive_rate: bool,
}

pub(in crate::gpu::game::graphics) fn uses_draw_parameters(words: &[u32]) -> bool {
    stage_facts(words).draw_parameters
}

pub(super) fn stage_facts(words: &[u32]) -> StageFacts {
    let mut facts = StageFacts {
        draw_parameters: false,
        sample_shading: false,
        sample_mask: false,
        primitive_rate: false,
    };
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            // A broken module still requires the conservative feature gates.
            // Primitive rate stops without a match, as the previous scan did.
            facts.draw_parameters = true;
            facts.sample_shading = true;
            facts.sample_mask = true;
            return facts;
        }
        let opcode = words[at] & 0xffff;
        if opcode == 17 && count == 2 && words[at + 1] == 4427 {
            facts.draw_parameters = true;
        }
        let decoration = match (opcode, count) {
            (71, n) if n >= 3 => Some(&words[at + 2..at + count]),
            (72, n) if n >= 4 => Some(&words[at + 3..at + count]),
            _ => None,
        };
        if let Some(decoration) = decoration {
            facts.sample_shading |= decoration[0] == 17
                || (decoration[0] == 11 && decoration.get(1).is_some_and(|n| matches!(n, 18 | 19)));
            if decoration[0] == 11 {
                match (opcode, count, decoration.get(1).copied()) {
                    (71, 4, Some(20)) => facts.sample_mask = true,
                    (71, 4, Some(4432)) | (72, 5, Some(4432)) => facts.primitive_rate = true,
                    _ => {}
                }
            }
        }
        at += count;
    }
    facts
}
