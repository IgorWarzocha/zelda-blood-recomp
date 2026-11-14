//! Finite may-origin facts. Different affine deltas at a join widen to unknown;
//! no unknown delta is ever used to chase a CPU-visible nested pointer.
use super::*;

#[derive(Clone, PartialEq, Eq)]
/// Candidates plus a reachable unknown alternative; empty-known is not unknown.
pub(super) struct Origins(pub Vec<Origin>, pub bool);

impl Default for Origins {
    fn default() -> Self {
        Self(Vec::new(), true)
    }
}

impl Origin {
    fn same_source(&self, other: &Self) -> bool {
        self.bank == other.bank
            && self.stride == other.stride
            && self.byte == other.byte
            && self.producer == other.producer
            && self.part == other.part
            && self.path == other.path
    }
}

impl Origins {
    pub fn one(origin: Origin) -> Self {
        Self(vec![origin], false)
    }
    pub fn empty() -> Self {
        Self(Vec::new(), false)
    }
    pub fn insert(&mut self, origin: Origin) -> bool {
        if let Some(old) = self.0.iter_mut().find(|old| old.same_source(&origin)) {
            if old.delta != origin.delta && old.delta.is_some() {
                old.delta = None;
                return true;
            }
            false
        } else {
            self.0.push(origin);
            true
        }
    }
    fn needs_insert(&self, origin: &Origin) -> bool {
        self.0
            .iter()
            .find(|old| old.same_source(origin))
            .is_none_or(|old| old.delta.is_some() && old.delta != origin.delta)
    }
    pub fn merge(&mut self, other: &Self) -> bool {
        let mut changed = !self.1 && other.1;
        self.1 |= other.1;
        for origin in &other.0 {
            if self.needs_insert(origin) {
                changed |= self.insert(origin.clone());
            }
        }
        changed
    }
    pub fn joined(&self, other: &Self) -> Option<Self> {
        if (self.1 || !other.1) && !other.0.iter().any(|origin| self.needs_insert(origin)) {
            return None;
        }
        let mut result = self.clone();
        result.merge(other);
        Some(result)
    }
}
