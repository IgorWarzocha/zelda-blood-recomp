//! Profile paths for one account's save journal.

use std::path::{Path, PathBuf};

use crate::AccountUid;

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
}
