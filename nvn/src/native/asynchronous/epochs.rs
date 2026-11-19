//! Visibility may finish out of order; the public replay frontier may not.
use super::*;
use crate::native::DeviceSession;

impl Scheduler {
    pub(super) fn complete_replay_through(&mut self, epoch: ReplayEpoch) {
        self.completed_replay_epoch = self.completed_replay_epoch.max(epoch.0);
        let completed = self.completed_replay_epoch;
        self.completed_visibility.retain(|epoch| *epoch > completed);
        self.fold_completed_visibility();
    }

    pub(super) fn complete_visibility_epoch(&mut self, epoch: ReplayEpoch) {
        self.completed_visibility.insert(epoch.0);
        self.fold_completed_visibility();
    }

    fn fold_completed_visibility(&mut self) {
        while self
            .completed_visibility
            .remove(&(self.completed_replay_epoch + 1))
        {
            self.completed_replay_epoch += 1;
        }
    }
}

impl DeviceSession {
    /// Reclamation attention only: this serial grants no byte or GPU authority.
    pub(in crate::native) fn reclamation_generation(&self) -> u64 {
        self.reclamation_generation
    }
}
