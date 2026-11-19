//! Command-local candidates select exact admitted metadata, never guest results.
use super::*;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
pub(super) enum Candidate {
    #[default]
    Unknown,
    Pointer(u64),
    Conflict,
}

#[derive(Clone)]
pub(super) enum Candidates {
    Fresh(Vec<Candidate>),
    Captured(Arc<[Candidate]>),
}

pub(super) struct Updates(Box<[(usize, Candidate)]>);

impl Updates {
    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(&*self.0)
    }
}

impl Candidates {
    pub(super) fn updates(self) -> Updates {
        Updates(
            self.iter()
                .copied()
                .enumerate()
                .filter(|(_, value)| !matches!(value, Candidate::Unknown))
                .collect(),
        )
    }
    pub(super) fn share(&mut self) {
        if let Self::Fresh(values) = self {
            *self = Self::Captured(std::mem::take(values).into());
        }
    }

    pub(super) fn retained_bytes(&self) -> usize {
        std::mem::size_of_val(&**self)
    }
}

impl std::ops::Deref for Candidates {
    type Target = [Candidate];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Fresh(values) => values,
            Self::Captured(values) => values,
        }
    }
}

pub(in crate::native::replay::native_shader) struct Hints<'a> {
    keys: &'a [n::GlobalHintKey],
    candidates: Candidates,
}

impl<'a> Hints<'a> {
    pub(super) fn new(keys: &'a [n::GlobalHintKey]) -> Self {
        Self {
            candidates: Candidates::Fresh(vec![Candidate::Unknown; keys.len()]),
            keys,
        }
    }

    pub(super) fn into_candidates(self) -> Candidates {
        self.candidates
    }

    pub(super) fn from_candidates(keys: &'a [n::GlobalHintKey], candidates: Candidates) -> Self {
        Self { keys, candidates }
    }

    pub(super) fn observe(&mut self, origin: &n::GlobalRoot, pointer: Option<u64>) {
        let Ok(slot) = self
            .keys
            .binary_search(&n::GlobalHintKey::from_root(origin))
        else {
            return;
        };
        let candidates: &mut [Candidate] = match &mut self.candidates {
            Candidates::Fresh(values) => values,
            Candidates::Captured(values) => Arc::make_mut(values),
        };
        candidates[slot] = match (candidates[slot], pointer) {
            (Candidate::Unknown, Some(pointer)) => Candidate::Pointer(pointer),
            (Candidate::Pointer(previous), Some(pointer)) if previous == pointer => {
                Candidate::Pointer(pointer)
            }
            _ => Candidate::Conflict,
        };
    }

    pub(super) fn apply(&mut self, updates: &Updates) {
        let candidates: &mut [Candidate] = match &mut self.candidates {
            Candidates::Fresh(values) => values,
            Candidates::Captured(values) => Arc::make_mut(values),
        };
        for &(slot, incoming) in &updates.0 {
            // Unknown is an unobserved slot, not a missing pointer. Missing
            // observations are Conflict and remain absorbing across runs.
            candidates[slot] = match (candidates[slot], incoming) {
                (Candidate::Unknown, value) => value,
                (Candidate::Pointer(a), Candidate::Pointer(b)) if a == b => incoming,
                _ => Candidate::Conflict,
            };
        }
    }

    pub(in crate::native::replay::native_shader) fn resolve(
        self,
        spans: &[n::MemorySpan],
    ) -> Vec<n::MemorySpan> {
        let mut populated = false;
        let slots = self
            .candidates
            .iter()
            .copied()
            .map(|candidate| {
                let Candidate::Pointer(pointer) = candidate else {
                    return n::MemorySpan::default();
                };
                // Normalization has already established unique non-overlapping guest
                // intervals and the operation's real physical owners and permissions.
                let Some(index) = spans
                    .partition_point(|span| span.guest <= pointer)
                    .checked_sub(1)
                else {
                    return n::MemorySpan::default();
                };
                let span = spans[index];
                if pointer - span.guest >= span.bytes || span.access == 0 {
                    return n::MemorySpan::default();
                }
                populated = true;
                span
            })
            .collect::<Vec<_>>();
        if populated { slots } else { Vec::new() }
    }
}
