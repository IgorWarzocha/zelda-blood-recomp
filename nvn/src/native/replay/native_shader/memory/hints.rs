//! Command-local candidates select exact admitted metadata, never guest results.
use super::*;

#[derive(Clone, Copy, Default)]
pub(super) enum Candidate {
    #[default]
    Unknown,
    Pointer(u64),
    Conflict,
}

pub(super) type Candidates = Vec<Candidate>;

pub(in crate::native::replay::native_shader) struct Hints<'a> {
    keys: &'a [n::GlobalHintKey],
    candidates: Candidates,
}

impl<'a> Hints<'a> {
    pub(super) fn new(keys: &'a [n::GlobalHintKey]) -> Self {
        Self {
            candidates: vec![Candidate::Unknown; keys.len()],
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
        let candidates = &mut self.candidates;
        candidates[slot] = match (candidates[slot], pointer) {
            (Candidate::Unknown, Some(pointer)) => Candidate::Pointer(pointer),
            (Candidate::Pointer(previous), Some(pointer)) if previous == pointer => {
                Candidate::Pointer(pointer)
            }
            _ => Candidate::Conflict,
        };
    }

    pub(in crate::native::replay::native_shader) fn resolve(
        self,
        spans: &[n::MemorySpan],
    ) -> Vec<n::MemorySpan> {
        let mut populated = false;
        let slots = self
            .candidates
            .into_iter()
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
