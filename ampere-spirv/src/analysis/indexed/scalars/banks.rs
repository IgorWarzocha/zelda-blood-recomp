//! Scalar writes preserve exact value names, not merely equal expression trees.
use super::Value;

pub(super) type Bank<const PAGES: usize> = super::super::banks::Bank<Value, PAGES>;

impl<const PAGES: usize> Bank<PAGES> {
    pub(super) fn set(&mut self, index: usize, value: Value) {
        let identical = match (&self[index], &value) {
            (None, None) => true,
            (Some(old), Some(new)) => old.runtime_identity() == new.runtime_identity(),
            _ => false,
        };
        if !identical {
            self[index] = value;
        }
    }
}
