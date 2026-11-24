//! A profile has one game or native inventory owner until its workers retire.
use crate::fault::BootFault;
use std::{
    fs::{File, OpenOptions},
    path::Path,
};

pub(crate) struct Lease {
    _file: File,
}

impl Lease {
    pub(crate) fn acquire(profile: &Path) -> Result<Self, BootFault> {
        let fail = |detail: String| BootFault::Graphics {
            detail: format!("profile ownership at {}: {detail}", profile.display()),
        };
        std::fs::create_dir_all(profile).map_err(|e| fail(e.to_string()))?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(profile.join("native-profile.lock"))
            .map_err(|e| fail(e.to_string()))?;
        file.try_lock().map_err(|error| {
            fail(format!(
                "cannot acquire exclusive game/preparation lease: {error}"
            ))
        })?;
        // Keep the original inode. Removing the file would let a second owner
        // create another lock while this owner is still draining accepted work.
        Ok(Self { _file: file })
    }
}
