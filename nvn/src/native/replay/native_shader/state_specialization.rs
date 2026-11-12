//! Snapshot only host-owned root metadata after the real resource admission.
use super::*;

pub(super) fn snapshot(stage: n::Stage, root: &n::RootState) -> vk::NativeStageSpecialization {
    let words = root.words();
    let mut constants = Vec::with_capacity(n::STATE_SPECIALIZATION_WORDS.len() + 1);
    constants.push((n::STATE_SPECIALIZATION_ENABLE, 1));
    constants.extend(
        n::STATE_SPECIALIZATION_WORDS
            .iter()
            .map(|&word| (n::STATE_SPECIALIZATION_BASE + word, words[word as usize])),
    );
    constants.sort_unstable_by_key(|value| value.0);
    vk::NativeStageSpecialization {
        stage: flags(stage),
        constants: constants.into(),
    }
}
