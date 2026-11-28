//! Qualify the original compare operands without a seed or alias bridge.
use super::{DeviceWords, GateCandidate, IssuePreparation, Resources};

pub(in crate::graphics) struct ResidentCompare {
    pub(in crate::graphics::guest_memory::coherency::plan) traced_reads: Option<(usize, usize)>,
}

impl Resources {
    /// Lend one authority view to the compares of this admitted body. No
    /// guest values are observed here. Each compare still qualifies its own
    /// exact operands and executes at its original position.
    pub(in crate::graphics) fn resident_predicates<'a>(
        &'a self,
        preparation: &'a IssuePreparation,
        candidate: &GateCandidate,
    ) -> impl FnMut(DeviceWords) -> Option<ResidentCompare> + use<'a> {
        let split = candidate.inputs.extra.is_some();
        let tracing = platform::frame_trace::event_enabled("nvn_input_bytes");
        let mut authority = None;
        move |words| {
            // A preservation copy after the compare requires a physical boundary.
            if split {
                return None;
            }
            let state = authority
                .get_or_insert_with(|| self.coherence.authority.lock().ok())
                .as_deref()?;
            let mut traced_reads = tracing.then_some((0, 0));
            for word in words.reads() {
                let pending = preparation.inputs.resident_predicate_word(state, word)?;
                if self.aliases.gated_preservation_has_image(
                    preparation.aliases.as_ref(),
                    word.physical..word.physical + 8,
                ) {
                    return None;
                }
                if let Some((prefix, accepted)) = &mut traced_reads {
                    *prefix += usize::from(pending);
                    *accepted += usize::from(!pending);
                }
            }
            Some(ResidentCompare { traced_reads })
        }
    }
}
