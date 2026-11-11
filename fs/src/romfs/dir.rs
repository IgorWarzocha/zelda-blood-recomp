//! RomFS directory snapshots. The flat index has files, not empty folders.

use crate::{
    CallError, DirectoryEntry, DirectoryMode, EntryKind, FsResult, Handle, HandleClass, HostFault,
};

use super::RomFs;
use super::path::file_relative;

pub(crate) struct RomDir {
    entries: Vec<DirectoryEntry>,
    next: usize,
}

impl std::fmt::Debug for RomDir {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RomDir")
            .field("entries", &self.entries.len())
            .field("next", &self.next)
            .finish()
    }
}

impl RomFs {
    pub fn entry_type(&self, path: &str) -> Result<EntryKind, CallError> {
        if !self.loaded() {
            return Err(CallError::Host(HostFault::Romfs));
        }
        if let Some(relative) = file_relative(&self.aliases, path) {
            if self.locate(&relative).is_some() {
                return Ok(EntryKind::File);
            }
        }
        if self.directory_prefix(path).is_some() {
            Ok(EntryKind::Directory)
        } else {
            Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
        }
    }

    pub fn open_directory(&mut self, path: &str, mode: u32) -> Result<Handle, CallError> {
        let Some(mode) = DirectoryMode::from_bits(mode) else {
            return Err(CallError::Guest(FsResult::OPEN_MODE));
        };
        if !self.loaded() {
            return Err(CallError::Host(HostFault::Romfs));
        }
        let Some(prefix) = self.directory_prefix(path) else {
            return Err(CallError::Guest(FsResult::PATH_NOT_FOUND));
        };
        let entries = self.snapshot(&prefix, mode)?;
        let slot = alloc_dir(&mut self.directories, &mut self.free_dirs)?;
        self.directories[slot] = Some(RomDir { entries, next: 0 });
        Ok(Handle::from_raw(Handle::ROMFS_DIRECTORY_BASE + slot as u64))
    }

    pub fn read_directory(
        &mut self,
        handle: Handle,
        max: i64,
    ) -> Result<Vec<DirectoryEntry>, CallError> {
        if max < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let slot = dir_slot(handle)?;
        let Some(dir) = self
            .directories
            .get_mut(slot)
            .and_then(|place| place.as_mut())
        else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        let take = usize::try_from(max).unwrap_or(usize::MAX);
        let end = dir.next.saturating_add(take).min(dir.entries.len());
        let out = dir.entries[dir.next..end].to_vec();
        dir.next = end;
        Ok(out)
    }

    pub fn directory_count(&self, handle: Handle) -> Result<i64, CallError> {
        let slot = dir_slot(handle)?;
        let Some(dir) = self.directories.get(slot).and_then(|place| place.as_ref()) else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        Ok(dir.entries.len() as i64)
    }

    pub fn close_directory(&mut self, handle: Handle) -> Result<(), CallError> {
        let slot = dir_slot(handle)?;
        let Some(place) = self.directories.get_mut(slot) else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        if place.take().is_none() {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        self.free_dirs.push(slot as u32);
        Ok(())
    }
}

fn dir_slot(handle: Handle) -> Result<usize, CallError> {
    match handle.classify() {
        Some(HandleClass::RomfsDirectory { slot }) => Ok(slot as usize),
        _ => Err(CallError::Guest(FsResult::INVALID_ARGUMENT)),
    }
}

fn alloc_dir(dirs: &mut Vec<Option<RomDir>>, free: &mut Vec<u32>) -> Result<usize, CallError> {
    if let Some(slot) = free.pop() {
        return Ok(slot as usize);
    }
    if dirs.len() >= Handle::ROMFS_DIRECTORY_SLOTS as usize {
        return Err(CallError::Host(HostFault::HandleTableFull));
    }
    let slot = dirs.len();
    dirs.push(None);
    Ok(slot)
}
