//! Owned ordered effects survive prefix publication without borrowing Resources.
use super::*;

#[derive(Default)]
pub(super) struct CutState {
    pub(super) pending: Pending,
    // Planner-local knowledge of which image representations can be reused
    // by the next operation. Not an accepted range/word or CPU-owner delta.
    pub(super) replicas: replicas::Replicas,
}

pub(super) struct Cut<'a> {
    pub(super) accepted: &'a Aliases,
    pub(super) state: &'a mut CutState,
}

impl<'a> Cut<'a> {
    pub(super) fn new(accepted: &'a Aliases, state: &'a mut CutState) -> Self {
        Self { accepted, state }
    }
}

impl CutState {
    pub(super) fn finish(mut self) -> (Pending, replicas::Replicas) {
        self.pending.raw_writes.seal();
        (self.pending, self.replicas)
    }
}
