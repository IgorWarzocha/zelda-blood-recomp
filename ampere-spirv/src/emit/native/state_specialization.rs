//! The runtime keys exact immutable root shape, never guest buffer contents.
use super::*;

impl Gen {
    pub(super) fn native_specialize_root32(&mut self, word: u32, raw: u32) -> u32 {
        if !STATE_SPECIALIZATION_WORDS.contains(&word) {
            return raw;
        }
        let enabled = self
            .module
            .spec_constant(self.uint_ty, 0, STATE_SPECIALIZATION_ENABLE);
        let value = self
            .module
            .spec_constant(self.uint_ty, 0, STATE_SPECIALIZATION_BASE + word);
        let enabled = self
            .module
            .with_id(171, self.bool_ty, &[enabled, self.zero]);
        self.module
            .with_id(169, self.uint_ty, &[enabled, value, raw])
    }
}
