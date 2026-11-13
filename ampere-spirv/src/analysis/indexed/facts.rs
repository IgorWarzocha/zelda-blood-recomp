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
    pub fn shifted(&self, shift: u32, add: u32) -> Self {
        let mut result = Self(Vec::new());
        for value in &self.0 {
            let stride = value
                .stride
                .checked_shl(shift)
                .filter(|&s| s != 0)
                .unwrap_or(1 << 31);
            result.merge(&Self::one(Congruence {
                stride,
                byte: value.byte.wrapping_shl(shift).wrapping_add(add) % stride,
            }));
        }
        result
    }
    pub fn merge(&mut self, other: &Self) -> bool {
        // CB64 discovery needs aligned may-alternatives even when an unknown
        // entry also reaches this value. Keep one congruence per byte residue
        // modulo 8 plus the unresolved class: at most nine monotone buckets.
        let bucket = |value: &Congruence| {
            if value.stride < 8 { 8 } else { value.byte % 8 }
        };
        let mut changed = false;
        for &b in &other.0 {
            let Some(a) = self.0.iter_mut().find(|a| bucket(a) == bucket(&b)) else {
                self.0.push(b);
                changed = true;
                continue;
            };
            let stride = a.stride.min(b.stride).min(
                1u32.checked_shl(a.byte.wrapping_sub(b.byte).trailing_zeros())
                    .unwrap_or(1 << 31),
            );
            let merged = Congruence {
                stride,
                byte: a.byte % stride,
            };
            changed |= *a != merged;
            *a = merged;
        }
        self.0.sort_by_key(bucket);
        changed
    }
}
