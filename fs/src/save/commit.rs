//! Commit steps. The ready rename is the point a crash can roll forward from.

use crate::FsResult;
use crate::disk::{self, NodeKind};
use crate::{CallError, HostFault};

use super::copy::{copy_tree, same_tree};
use super::swap::{SwapStatus, swap_in};
use super::{CommitProgress, CommitStop, MOVE_TRIES, SaveTransaction};

impl SaveTransaction {
    pub fn commit(&mut self) -> Result<(), CallError> {
        match self.drive(None)? {
            CommitProgress::Completed => Ok(()),
            CommitProgress::Stopped(_) => Err(CallError::Host(HostFault::SaveJournal)),
        }
    }

    pub fn commit_stopping(&mut self, stop: CommitStop) -> Result<CommitProgress, CallError> {
        self.drive(Some(stop))
    }

    fn drive(&mut self, stop: Option<CommitStop>) -> Result<CommitProgress, CallError> {
        if !self.activity.dirty {
            return Ok(CommitProgress::Completed);
        }
        self.activity.writers = self.activity.writers.saturating_add(1);
        self.commit_pending = true;
        let result = self.steps(stop);
        self.activity.writers = self.activity.writers.saturating_sub(1);
        self.commit_pending = false;
        result
    }

    fn steps(&mut self, stop: Option<CommitStop>) -> Result<CommitProgress, CallError> {
        let work = self.layout.working_copy.clone();
        let staging = self.layout.staging.clone();
        let newest = self.newest().to_path_buf();
        let base = match disk::kind(&newest).map_err(super::journal)? {
            NodeKind::Missing => None,
            _ => Some(newest),
        };
        disk::remove_tree(&staging).map_err(super::journal)?;
        let all_linked = match copy_tree(&work, &staging, base.as_deref(), true) {
            Ok(all_linked) => all_linked,
            Err(_) => {
                let _ = disk::remove_tree(&staging);
                return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
            }
        };
        if stop == Some(CommitStop::AfterStage) {
            return Ok(CommitProgress::Stopped(CommitStop::AfterStage));
        }
        let identical = all_linked
            && base
                .as_ref()
                .is_some_and(|base_path| same_tree(&staging, base_path).unwrap_or(false));
        if identical {
            let _ = disk::remove_tree(&staging);
            self.activity.dirty = false;
            return self.finish_swap(stop);
        }
        self.publish_ready(&staging, stop)
    }

    fn publish_ready(
        &mut self,
        staging: &std::path::Path,
        stop: Option<CommitStop>,
    ) -> Result<CommitProgress, CallError> {
        let seq = self
            .ready_seq
            .checked_add(1)
            .ok_or(CallError::Host(HostFault::SaveJournal))?;
        let ready = self.layout.ready(seq);
        if disk::move_dir(staging, &ready, MOVE_TRIES).is_err() {
            let _ = disk::remove_tree(staging);
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        if let Some(old) = self.ready.take() {
            let _ = disk::remove_tree(&old);
        }
        self.ready_seq = seq;
        self.ready = Some(ready);
        self.activity.dirty = false;
        if stop == Some(CommitStop::AfterFinish) {
            return Ok(CommitProgress::Stopped(CommitStop::AfterFinish));
        }
        self.finish_swap(stop)
    }

    fn finish_swap(&mut self, stop: Option<CommitStop>) -> Result<CommitProgress, CallError> {
        match swap_in(self, stop)? {
            SwapStatus::Stopped(stop) => Ok(CommitProgress::Stopped(stop)),
            SwapStatus::Done | SwapStatus::Waiting => Ok(CommitProgress::Completed),
        }
    }
}
