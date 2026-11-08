//! Mount table and the first-use profile layout.

use std::path::PathBuf;

use crate::disk;
use crate::romfs::mount_name_ok;
use crate::save::SaveLayout;
use crate::save::SaveTransaction;
use crate::{AccountUid, ApplicationId, CallError, FsResult, APPLICATION_ID};

use super::path::{Mount, MountKind, MountName};
use super::HostFs;

impl HostFs {
    pub fn mount_save(&mut self, name: &str, uid: AccountUid) -> Result<(), CallError> {
        let name = parse_mount(name)?;
        if !self.account_matches(uid) {
            return Err(CallError::Guest(FsResult::TARGET_NOT_FOUND));
        }
        self.storage_init()?;
        if self.save_mounts == 0 {
            let save = self
                .save
                .as_mut()
                .ok_or(Self::fault(crate::HostFault::SaveJournal))?;
            save.create_working_copy()?;
        }
        let root = self
            .save
            .as_ref()
            .ok_or(Self::fault(crate::HostFault::SaveJournal))?
            .layout()
            .working_copy
            .clone();
        match self.add_mount(name, MountKind::Save, root) {
            Ok(()) => {
                self.save_mounts += 1;
                Ok(())
            }
            Err(err) => {
                if self.save_mounts == 0 {
                    if let Some(save) = self.save.as_mut() {
                        let _ = save.discard_working_copy();
                    }
                }
                Err(err)
            }
        }
    }

    pub fn mount_save_read_only(
        &mut self,
        name: &str,
        application: ApplicationId,
        uid: AccountUid,
    ) -> Result<(), CallError> {
        let name = parse_mount(name)?;
        if application != APPLICATION_ID || !self.account_matches(uid) {
            return Err(CallError::Guest(FsResult::TARGET_NOT_FOUND));
        }
        self.storage_init()?;
        let root = self
            .save
            .as_ref()
            .ok_or(Self::fault(crate::HostFault::SaveJournal))?
            .layout()
            .committed
            .clone();
        self.add_mount(name, MountKind::SaveReadOnly, root)
    }

    pub fn mount_temporary(&mut self, name: &str) -> Result<(), CallError> {
        let name = parse_mount(name)?;
        self.storage_init()?;
        let root = self
            .profile
            .as_ref()
            .ok_or(Self::fault(crate::HostFault::NoProfile))?
            .join("temp");
        self.add_mount(name, MountKind::Temporary, root)
    }

    pub fn mount_rom(&mut self, name: &str) -> Result<(), CallError> {
        if !mount_name_ok(name) {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        if self
            .mounts
            .iter()
            .any(|mount| mount.kind == MountKind::Rom && mount.name.as_str() == name)
        {
            return Ok(());
        }
        let name = MountName::parse(name).ok_or(CallError::Guest(FsResult::INVALID))?;
        self.add_mount(name, MountKind::Rom, PathBuf::new())
    }

    pub fn unmount(&mut self, name: &str) -> Result<(), CallError> {
        if let Some(save) = self.save.as_ref() {
            save.flush()?;
        }
        let Some(pos) = self
            .mounts
            .iter()
            .position(|mount| mount.name.as_str() == name)
        else {
            return Err(CallError::Guest(FsResult::PATH_NOT_FOUND));
        };
        let kind = self.mounts[pos].kind;
        self.mounts.remove(pos);
        if kind == MountKind::Save {
            self.save_mounts = self.save_mounts.saturating_sub(1);
            if self.save_mounts == 0 {
                if let Some(save) = self.save.as_mut() {
                    save.discard_working_copy()?;
                }
            }
        }
        Ok(())
    }

    pub fn commit(&mut self, name: &str) -> Result<(), CallError> {
        let kind = self
            .mounts
            .iter()
            .find(|mount| mount.name.as_str() == name)
            .map(|mount| mount.kind)
            .ok_or(CallError::Guest(FsResult::PATH_NOT_FOUND))?;
        match kind {
            MountKind::Rom => Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN)),
            MountKind::Save => self
                .save
                .as_mut()
                .ok_or(Self::fault(crate::HostFault::SaveJournal))?
                .commit(),
            _ => self.sync_open_writers(),
        }
    }

    pub fn ensure_save_data(&mut self, uid: AccountUid) -> Result<(), CallError> {
        if !self.account_matches(uid) {
            return Err(CallError::Guest(FsResult::TARGET_NOT_FOUND));
        }
        self.storage_init()
    }

    pub fn save_data_exists(
        &mut self,
        application: ApplicationId,
        uid: AccountUid,
    ) -> Result<bool, CallError> {
        if application != APPLICATION_ID || !self.account_matches(uid) {
            return Ok(false);
        }
        self.storage_init()?;
        Ok(true)
    }

    pub(crate) fn storage_init(&mut self) -> Result<(), CallError> {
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
        disk::ensure_dir_all(save.layout().committed)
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

    pub(crate) fn add_mount(
        &mut self,
        name: MountName,
        kind: MountKind,
        root: PathBuf,
    ) -> Result<(), CallError> {
        if self
            .mounts
            .iter()
            .any(|mount| mount.name.as_str() == name.as_str())
        {
            return Err(CallError::Guest(FsResult::ALREADY_EXISTS));
        }
        if self.mounts.len() >= super::MOUNT_CAP {
            return Err(Self::fault(crate::HostFault::MountTableFull));
        }
        self.mounts.push(Mount { kind, name, root });
        Ok(())
    }
}

pub(crate) fn parse_mount(name: &str) -> Result<MountName, CallError> {
    MountName::parse(name).ok_or(CallError::Guest(FsResult::INVALID_ARGUMENT))
}
