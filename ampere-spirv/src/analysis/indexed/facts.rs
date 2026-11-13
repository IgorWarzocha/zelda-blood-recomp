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

impl Origins {
    pub fn one(origin: Origin) -> Self {
        Self(vec![origin], false)
    }
    pub fn empty() -> Self {
        Self(Vec::new(), false)
    }
    pub fn insert(&mut self, origin: Origin) -> bool {
        if let Some(old) = self.0.iter_mut().find(|old| {
            Origin {
                delta: None,
                ..(*old).clone()
            } == Origin {
                delta: None,
                ..origin.clone()
            }
        }) {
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
    pub fn merge(&mut self, other: &Self) -> bool {
        let mut changed = !self.1 && other.1;
        self.1 |= other.1;
        for origin in &other.0 {
            changed |= self.insert(origin.clone());
        }
        changed
    }
    pub fn clear(&mut self) {
        self.0.clear();
        self.1 = true;
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Indices(pub Vec<Congruence>);
impl Default for Indices {
    fn default() -> Self {
        Self(vec![UNKNOWN])
    }
}
impl Indices {
    pub fn one(value: Congruence) -> Self {
        Self(vec![value])
    }
    pub fn merge(&mut self, other: &Self) -> bool {
        let Some(&b) = other.0.first() else {
            return false;
        };
        let Some(a) = self.0.first_mut() else {
            self.0.push(b);
            return true;
        };
        let stride = a.stride.min(b.stride).min(
            1u32.checked_shl(a.byte.wrapping_sub(b.byte).trailing_zeros())
                .unwrap_or(1 << 31),
        );
        let merged = Congruence {
            stride,
            byte: a.byte % stride,
        };
        let changed = *a != merged;
        *a = merged;
        changed
    }
}
