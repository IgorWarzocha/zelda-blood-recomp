//! Exact instruction membership copied with each scalar CFG state.
//! Instruction indices share one immutable source's dense index domain.

// Insert/union always leave the last word nonzero, so vector equality is set
// equality; padding never creates a spurious fixed-point change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Sampled(Vec<u64>);

impl Sampled {
    pub(super) fn insert(&mut self, instruction: usize) -> bool {
        let word = instruction / 64;
        let mask = 1u64 << (instruction % 64);
        if word >= self.0.len() {
            self.0.resize(word + 1, 0);
        }
        let fresh = self.0[word] & mask == 0;
        self.0[word] |= mask;
        fresh
    }

    pub(super) fn merge(&mut self, other: &Self) -> bool {
        let mut changed = self.0.len() < other.0.len();
        if changed {
            self.0.resize(other.0.len(), 0);
        }
        for (left, right) in self.0.iter_mut().zip(&other.0) {
            changed |= *left & *right != *right;
            *left |= *right;
        }
        changed
    }
}
