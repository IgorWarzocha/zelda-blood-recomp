//! First use of the profile directory.
//!
//! Callers check arguments before this runs, so a rejected name, account, or
//! cache size does not create `save`, `temp`, or `cache`.

use crate::CallError;
use crate::disk;
use crate::save::{SaveLayout, SaveTransaction};

use super::HostFs;

impl HostFs {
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
