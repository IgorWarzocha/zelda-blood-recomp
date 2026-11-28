//! Journaled application save under the profile directory.
//!
//! `save/<uid>` is the committed save. The mount root is `save-tx/work`.
//! Commit copies that tree to `save-tx/new`, then renames it to `save-tx/ready-<n>`.
//! That rename is the commit point. Later steps move the previous save aside and
//! swap the ready directory in. The calling thread runs every step, so [`SaveTransaction::commit`]
//! returns the guest result and drop cannot outlive the copy.

mod activity;
mod backup;
mod commit;
mod copy;
mod layout;
mod recover;
mod swap;

use std::io;
use std::path::Path;

use crate::disk;
use crate::{CallError, HostFault};

use self::copy::copy_tree;

pub use activity::{BUSY_WINDOW_NS, SaveActivity};
pub use backup::BACKUPS_KEPT;
pub use layout::SaveLayout;
pub use recover::RecoveredCommit;

/// Ordered commit steps. [`CommitStep::Finish`] is the commit point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CommitStep {
    Stage = 1,
    Finish = 2,
    RetireCommitted = 3,
    SwapIn = 4,
    Archive = 5,
}

/// Stop after a step and leave the disk as a crash at that point would.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitStop {
    AfterStage,
    AfterFinish,
    AfterRetire,
    AfterSwap,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommitProgress {
    Completed,
    Stopped(CommitStop),
}

pub(crate) const MOVE_TRIES: u32 = 40;
pub(crate) const SWAP_TRIES: u32 = 4;

/// In-memory view of one save journal.
#[derive(Clone, Debug)]
pub struct SaveTransaction {
    layout: SaveLayout,
    activity: SaveActivity,
    ready_seq: u32,
    ready: Option<std::path::PathBuf>,
    commit_pending: bool,
    backup_clock_ns: Option<u64>,
}

impl SaveTransaction {
    pub fn new(layout: SaveLayout) -> Self {
        Self {
            layout,
            activity: SaveActivity::default(),
            ready_seq: 0,
            ready: None,
            commit_pending: false,
            backup_clock_ns: None,
        }
    }

    pub fn layout(&self) -> &SaveLayout {
        &self.layout
    }

    pub fn activity(&self) -> SaveActivity {
        self.activity
    }

    pub fn ready_seq(&self) -> u32 {
        self.ready_seq
    }

    pub fn commit_pending(&self) -> bool {
        self.commit_pending
    }

    pub fn is_busy(&self, now_ns: u64) -> bool {
        self.activity.is_busy(now_ns)
    }

    pub fn note_change(&mut self, now_ns: u64) {
        self.activity.dirty = true;
        self.activity.changed_at_ns = Some(now_ns);
    }

    pub fn begin_writer(&mut self, now_ns: u64) {
        self.activity.writers = self.activity.writers.saturating_add(1);
        self.note_change(now_ns);
    }

    pub fn end_writer(&mut self, now_ns: u64) {
        self.note_change(now_ns);
        self.activity.writers = self.activity.writers.saturating_sub(1);
    }

    /// Fixed backup clock for tests. `None` uses the system clock.
    pub fn set_backup_clock_ns(&mut self, ns: Option<u64>) {
        self.backup_clock_ns = ns;
    }

    /// Commit has already finished on the caller. This is the wait point the
    /// runtime uses before exit and unmount.
    pub fn flush(&self) -> Result<(), CallError> {
        let _ = self.commit_pending;
        Ok(())
    }

    /// Mount a working copy of the newest save.
    pub fn create_working_copy(&mut self) -> Result<(), CallError> {
        let source = self.newest().to_path_buf();
        let work = self.layout.working_copy.clone();
        disk::remove_tree(&work).map_err(journal)?;
        if let Err(err) = copy_tree(&source, &work, None, false) {
            let _ = disk::remove_tree(&work);
            return Err(journal(err));
        }
        Ok(())
    }

    /// Clear the dirty bit and remove the working copy.
    ///
    /// Removal is best-effort. A file can still be open; the next working copy
    /// removes the directory again.
    pub fn discard_working_copy(&mut self) -> Result<(), CallError> {
        self.activity.dirty = false;
        let _ = disk::remove_tree(&self.layout.working_copy);
        Ok(())
    }

    pub(crate) fn newest(&self) -> &Path {
        self.ready.as_deref().unwrap_or(&self.layout.committed)
    }

    pub(crate) fn backup_now(&self) -> u64 {
        self.backup_clock_ns.unwrap_or_else(crate::disk::now_ns)
    }
}

pub(crate) fn journal(_err: io::Error) -> CallError {
    CallError::Host(HostFault::SaveJournal)
}

#[cfg(test)]
mod commit_tests;
#[cfg(test)]
mod recover_tests;
#[cfg(test)]
mod test_support;
