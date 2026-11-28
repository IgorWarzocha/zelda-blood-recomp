//! Writable profile storage: save, temporary, and cache mounts, plus RomFS alias names.
//!
//! RomFS aliases share one read-only image. The image itself lives in [`crate::romfs`].

mod cache;
mod dir;
mod file;
mod mount;
mod path;

pub use cache::{CacheList, CacheStorageInfo};
pub use dir::{HostDirectory, ListedEntry};
pub use file::HostFile;
pub use path::{Mount, MountKind, MountName};

use std::path::{Path, PathBuf};

use crate::disk;
use crate::save::{RecoveredCommit, SaveActivity, SaveLayout, SaveTransaction};
use crate::{AccountUid, CallError, FsResult, HostFault};

pub const MOUNT_CAP: usize = 16;
pub const FILE_CAP: usize = 1024;
pub const DIRECTORY_CAP: usize = 256;
pub const PATH_CAP: usize = 1100;
pub const CACHE_LIST_CAP: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileError {
    AlreadyInUse,
    Empty,
}

/// Host filesystem for one profile directory.
#[derive(Debug)]
pub struct HostFs {
    profile: Option<PathBuf>,
    account: Option<AccountUid>,
    storage_ready: bool,
    mounts: Vec<Mount>,
    files: Vec<Option<file::OpenHost>>,
    directories: Vec<Option<HostDirectory>>,
    cache_lists: Vec<Option<CacheList>>,
    save: Option<SaveTransaction>,
    save_mounts: u32,
    recovered: Vec<RecoveredCommit>,
}

impl Default for HostFs {
    fn default() -> Self {
        Self {
            profile: None,
            account: None,
            storage_ready: false,
            mounts: Vec::new(),
            files: Vec::new(),
            directories: Vec::new(),
            cache_lists: Vec::new(),
            save: None,
            save_mounts: 0,
            recovered: Vec::new(),
        }
    }
}

impl HostFs {
    pub fn profile(&self) -> Option<&Path> {
        self.profile.as_deref()
    }

    pub fn storage_ready(&self) -> bool {
        self.storage_ready
    }

    pub fn mounts(&self) -> &[Mount] {
        &self.mounts
    }

    pub fn save_activity(&self) -> SaveActivity {
        self.save
            .as_ref()
            .map(SaveTransaction::activity)
            .unwrap_or_default()
    }

    pub fn recovery(&self) -> &[RecoveredCommit] {
        &self.recovered
    }

    /// Exit wait point. This never publishes dirty work as an implicit commit.
    pub fn flush_save(&self) -> Result<(), CallError> {
        self.sync_open_writers()?;
        if let Some(save) = &self.save {
            save.flush()?;
        }
        Ok(())
    }

    pub fn set_profile(&mut self, dir: &Path) -> Result<(), ProfileError> {
        if self.storage_ready {
            return Err(ProfileError::AlreadyInUse);
        }
        if dir.as_os_str().is_empty() {
            return Err(ProfileError::Empty);
        }
        self.profile = Some(dir.to_path_buf());
        Ok(())
    }

    pub fn set_account(&mut self, uid: AccountUid) -> Result<(), ProfileError> {
        if self.storage_ready {
            return Err(ProfileError::AlreadyInUse);
        }
        self.account = Some(uid);
        Ok(())
    }

    pub fn rom_prefix<'a>(&self, path: &'a str) -> Option<&'a str> {
        path::rom_prefix(&self.mounts, path)
    }

    /// `nn::fs::SetPriorityOnCurrentThread`. Host I/O is not ordered by this value.
    pub fn set_priority(&self, priority: i32) {
        let _ = (self, priority);
    }

    fn touch_save(&mut self) {
        let now = disk::now_ns();
        if let Some(save) = self.save.as_mut() {
            save.note_change(now);
        }
    }

    fn begin_writer(&mut self) {
        let now = disk::now_ns();
        if let Some(save) = self.save.as_mut() {
            save.begin_writer(now);
        }
    }

    fn end_writer(&mut self) {
        let now = disk::now_ns();
        if let Some(save) = self.save.as_mut() {
            save.end_writer(now);
        }
    }

    fn mutate_path(&mut self, path: &str) -> Result<PathBuf, CallError> {
        let (kind, host) = path::resolve_host_path(&self.mounts, path).map_err(CallError::Guest)?;
        if kind == MountKind::SaveReadOnly {
            return Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN));
        }
        if kind == MountKind::Save {
            self.touch_save();
        }
        Ok(host)
    }

    fn account_matches(&self, uid: AccountUid) -> bool {
        self.account == Some(uid)
    }

    fn fault(fault: HostFault) -> CallError {
        CallError::Host(fault)
    }
}

// Create profile directories on first use, after the mount/cache caller validates arguments.
impl HostFs {
    fn storage_init(&mut self) -> Result<(), CallError> {
        if self.storage_ready {
            return Ok(());
        }
        let profile = self
            .profile
            .clone()
            .ok_or(Self::fault(crate::HostFault::NoProfile))?;
        let account = self
            .account
            .ok_or(Self::fault(crate::HostFault::NoAccount))?;
        if profile.as_os_str().len() >= 1024 {
            return Err(Self::fault(crate::HostFault::Storage));
        }
        disk::ensure_dir_all(&profile).map_err(|_| Self::fault(crate::HostFault::Storage))?;
        disk::ensure_dir_all(&profile.join("save"))
            .map_err(|_| Self::fault(crate::HostFault::Storage))?;
        let layout = SaveLayout::from_profile(&profile, account);
        disk::ensure_dir_all(&layout.transaction_root)
            .map_err(|_| Self::fault(crate::HostFault::Storage))?;
        disk::ensure_dir_all(&layout.backup_root)
            .map_err(|_| Self::fault(crate::HostFault::Storage))?;
        let mut save = SaveTransaction::new(layout);
        let recovered = save.recover()?;
        disk::ensure_dir_all(&save.layout().committed)
            .map_err(|_| Self::fault(crate::HostFault::Storage))?;
        let temp = profile.join("temp");
        disk::remove_tree(&temp).map_err(|_| Self::fault(crate::HostFault::Storage))?;
        disk::ensure_dir_all(&temp).map_err(|_| Self::fault(crate::HostFault::Storage))?;
        disk::ensure_dir_all(&profile.join("cache"))
            .map_err(|_| Self::fault(crate::HostFault::Storage))?;
        self.recovered = recovered;
        self.save = Some(save);
        self.storage_ready = true;
        Ok(())
    }
}
