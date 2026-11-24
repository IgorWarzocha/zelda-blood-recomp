//! Admit the original module once. Consumers raise their own faults at their
//! original cuts; remapping descriptor binding words preserves every other fact.
use super::native::{ShaderAdmission, ShaderGate};
use crate::Error;

#[derive(Default)]
pub(super) struct StageFacts {
    pub draw_parameters: bool,
    pub sample_shading: bool,
    pub sample_mask: bool,
    pub primitive_rate: bool,
}

/// Binding renumbering and palette keys reuse this record. A later consumer
/// must not walk the same words again.
pub(super) struct BindingProof {
    pub patches: Vec<(usize, u32)>,
    pub result: Result<(), Error>,
    pub rate_specs: u16,
}

pub(super) struct AdmittedModule<'a> {
    pub words: &'a [u32],
    pub facts: StageFacts,
    pub bindings: BindingProof,
    pub native: Option<ShaderGate>,
    pub local_size: Option<[u32; 3]>,
}

pub(super) fn admit_module<'a>(
    words: &'a [u32],
    heap: bool,
    mut native: Option<ShaderAdmission<'_>>,
) -> AdmittedModule<'a> {
    let mut facts = StageFacts::default();
    let mut patches = Vec::new();
    let header_valid = valid_header(words);
    let mut heap_result = if header_valid {
        Ok(())
    } else {
        Err(Error::Shader)
    };
    let mut rate_specs = 0u16;
    let mut intact = true;
    let mut local_size = None;
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || at + count > words.len() {
            // A broken module still requires the conservative feature gates.
            // Primitive rate stops without a match, as the previous scan did.
            // Heap lowering reports the shader fault after those gates.
            facts.draw_parameters = true;
            facts.sample_shading = true;
            facts.sample_mask = true;
            intact = false;
            if heap_result.is_ok() {
                heap_result = Err(Error::Shader);
            }
            break;
        }
        let opcode = words[at] & 0xffff;
        if let Some(native) = &mut native {
            native.observe(opcode, &words[at..at + count]);
        }
        // The first literal LocalSize is authoritative for subgroup pinning.
        if header_valid && local_size.is_none() && opcode == 16 && count >= 6 && words[at + 2] == 17
        {
            local_size = Some([words[at + 3], words[at + 4], words[at + 5]]);
        }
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
        if opcode == 71 && count == 4 {
            match words[at + 2] {
                34 if heap && heap_result.is_ok() && words[at + 3] != 0 => {
                    heap_result = Err(Error::Unsupported);
                }
                33 if heap && heap_result.is_ok() => {
                    patches.push((at + 3, words[at + 3]));
                }
                1 => {
                    if let Some(index) = words[at + 3].checked_sub(0x5652_0000).filter(|&i| i < 16)
                    {
                        rate_specs |= 1 << index;
                    }
                }
                _ => {}
            }
        }
        at += count;
    }
    AdmittedModule {
        words,
        facts,
        bindings: BindingProof {
            patches,
            result: heap_result,
            rate_specs,
        },
        native: native.map(|observer| observer.finish(intact)),
        local_size,
    }
}

pub(super) fn valid_header(words: &[u32]) -> bool {
    words.len() >= 5 && words[0] == 0x0723_0203
}
