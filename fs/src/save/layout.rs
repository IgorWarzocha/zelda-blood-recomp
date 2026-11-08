//! Profile paths and the three-second save-busy window.

use std::path::{Path, PathBuf};

use crate::AccountUid;

/// Committed saves retained under `save-backup`.
pub const BACKUPS_KEPT: usize = 3;

/// A save file open for writing, or a dirty save younger than this, is busy.
pub const BUSY_WINDOW_NS: u64 = 3_000_000_000;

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

/// Why the host reports a save in progress.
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::AccountUid;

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
    fn a_clean_journal_does_not_create_directories() {
        let layout =
            SaveLayout::from_profile(Path::new("/profile"), AccountUid { low: 0, high: 0 });
        let mut save = super::super::SaveTransaction::new(layout);
        assert!(save.commit().is_ok());
        assert!(save.flush().is_ok());
        assert!(save.recover().unwrap().is_empty());
        assert!(!save.commit_pending());
        assert!(!Path::new("/profile/save-tx/work").exists());
    }
}
