//! Journaled application save under the profile directory.
//!
//! `save/<uid>` is the committed save. The mount's root is `save-tx/work`.
//! Commit copies that working tree to `save-tx/new`, then renames it to
//! `save-tx/ready-<n>`. That rename is the commit point. Later steps move the
//! previous `save/<uid>` aside and swap the ready directory in. A crash before
//! the commit point leaves the previous save. The newest three committed saves
//! are kept in `save-backup`. This module records the layout and does not copy,
//! rename, or spawn the commit thread.

use std::path::{Path, PathBuf};

use super::{AccountUid, CallError};

/// Committed saves retained under `save-backup`.
pub const BACKUPS_KEPT: usize = 3;

/// A save file open for writing, or a dirty save younger than this, is busy.
pub const BUSY_WINDOW_NS: u64 = 3_000_000_000;

/// Ordered Commit steps. [`CommitStep::Finish`] is the commit point.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum CommitStep {
    /// Copy `work` onto `new` and flush. Unchanged files hard-link to the newest save.
    Stage = 1,
    /// Rename `new` to `ready-<n>`, and drop a ready directory this one supersedes.
    Finish = 2,
    /// Rename `save/<uid>` to `save-tx/old`.
    RetireCommitted = 3,
    /// Rename `ready-<n>` to `save/<uid>`.
    SwapIn = 4,
    /// Move `old` to `save-backup/<utc>` and keep [`BACKUPS_KEPT`] directories.
    Archive = 5,
}

/// What startup does with a journal left behind by a crash.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecoveredCommit {
    /// `save-tx/new` was an unfinished copy and is deleted.
    RolledBackStaging,
    /// `new` was the only remaining copy and becomes `save/<uid>`.
    AdoptedStaging,
    /// The highest `ready-<n>` is swapped in. Older ready directories are deleted.
    RolledForward,
    /// `save/<uid>` was absent and no ready commit existed, so `old` moves back.
    RestoredRetired,
    /// A leftover `old` moves under `save-backup`.
    ArchivedRetired,
    /// `save-tx/work` held changes no Commit took, and is deleted.
    DiscardedWorkingCopy,
}

/// Profile-relative locations of one account's save journal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SaveLayout {
    pub committed: PathBuf,
    pub transaction_root: PathBuf,
    pub working_copy: PathBuf,
    pub staging: PathBuf,
    pub retired: PathBuf,
    pub backup_root: PathBuf,
}

impl SaveLayout {
    pub fn from_profile(profile: &Path, uid: AccountUid) -> Self {
        let transaction_root = profile.join("save-tx");
        Self {
            committed: profile.join("save").join(uid.directory_name()),
            transaction_root: transaction_root.clone(),
            working_copy: transaction_root.join("work"),
            staging: transaction_root.join("new"),
            retired: transaction_root.join("old"),
            backup_root: profile.join("save-backup"),
        }
    }

    /// `save-tx/ready-<seq>`, zero-padded to 10 digits.
    pub fn ready(&self, seq: u32) -> PathBuf {
        self.transaction_root.join(format!("ready-{seq:010}"))
    }
}

/// Why [`super::host`] reports a save in progress. `writers` covers a background Commit:
/// the commit increments it until the thread finishes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SaveActivity {
    pub writers: u32,
    pub dirty: bool,
    pub changed_at_ns: Option<u64>,
}

impl SaveActivity {
    pub fn is_busy(self, now_ns: u64) -> bool {
        if self.writers > 0 {
            return true;
        }
        match self.changed_at_ns {
            Some(then) if self.dirty => now_ns.saturating_sub(then) < BUSY_WINDOW_NS,
            _ => false,
        }
    }
}

/// In-memory view of one save journal. Commit, flush, and recovery do not touch disk.
#[derive(Clone, Debug)]
pub struct SaveTransaction {
    layout: SaveLayout,
    activity: SaveActivity,
    ready_seq: u32,
    commit_pending: bool,
}

impl SaveTransaction {
    pub fn new(layout: SaveLayout) -> Self {
        Self {
            layout,
            activity: SaveActivity::default(),
            ready_seq: 0,
            commit_pending: false,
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

    pub fn commit(&mut self) -> Result<(), CallError> {
        let _ = self;
        Err(CallError::Unimplemented)
    }

    pub fn flush(&self) -> Result<(), CallError> {
        let _ = self;
        Err(CallError::Unimplemented)
    }

    pub fn recover(&mut self) -> Result<RecoveredCommit, CallError> {
        let _ = self;
        Err(CallError::Unimplemented)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::{AccountUid, CallError};
    use super::*;

    #[test]
    fn layout_names_the_journal_directories() {
        let uid = AccountUid {
            low: 0x11,
            high: 0x22,
        };
        let layout = SaveLayout::from_profile(Path::new("/profile"), uid);
        assert_eq!(
            layout.committed,
            Path::new("/profile/save/00000000000000220000000000000011")
        );
        assert_eq!(layout.working_copy, Path::new("/profile/save-tx/work"));
        assert_eq!(layout.staging, Path::new("/profile/save-tx/new"));
        assert_eq!(layout.retired, Path::new("/profile/save-tx/old"));
        assert_eq!(layout.backup_root, Path::new("/profile/save-backup"));
        assert_eq!(
            layout.ready(3),
            Path::new("/profile/save-tx/ready-0000000003")
        );
    }

    #[test]
    fn busy_tracks_writers_and_the_three_second_window() {
        let idle = SaveActivity::default();
        assert!(!idle.is_busy(10));

        let writing = SaveActivity {
            writers: 1,
            dirty: false,
            changed_at_ns: None,
        };
        assert!(writing.is_busy(0));

        let dirty = SaveActivity {
            writers: 0,
            dirty: true,
            changed_at_ns: Some(1_000),
        };
        assert!(dirty.is_busy(1_000 + BUSY_WINDOW_NS - 1));
        assert!(!dirty.is_busy(1_000 + BUSY_WINDOW_NS));

        let unmarked = SaveActivity {
            writers: 0,
            dirty: true,
            changed_at_ns: None,
        };
        assert!(!unmarked.is_busy(0));
    }

    #[test]
    fn commit_and_flush_do_not_run() {
        let layout =
            SaveLayout::from_profile(Path::new("/profile"), AccountUid { low: 0, high: 0 });
        let mut save = SaveTransaction::new(layout);
        assert_eq!(save.commit(), Err(CallError::Unimplemented));
        assert_eq!(save.flush(), Err(CallError::Unimplemented));
        assert_eq!(save.recover(), Err(CallError::Unimplemented));
        assert!(!save.commit_pending());
        assert!(!Path::new("/profile/save-tx/work").exists());
    }
}
