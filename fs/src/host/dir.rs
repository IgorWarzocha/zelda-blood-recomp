//! Host directory snapshots. The listing is taken whole at open.

use crate::disk::{self, NodeKind};
use crate::result::map_io;
use crate::{CallError, DirectoryEntry, DirectoryMode, EntryKind, FsResult, Handle, HandleClass};

use super::path::resolve_host_path;
use super::HostFs;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListedEntry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
}

/// Directory listing taken whole at open. `next` is the read cursor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostDirectory {
    pub handle: Handle,
    pub entries: Vec<ListedEntry>,
    pub next: usize,
    pub mode: DirectoryMode,
}

impl HostFs {
    pub fn open_directories(&self) -> impl Iterator<Item = &HostDirectory> {
        self.directories.iter().filter_map(Option::as_ref)
    }

    pub fn entry_type(&self, path: &str) -> Result<EntryKind, CallError> {
        let (_, host_path) = resolve_host_path(&self.mounts, path).map_err(CallError::Guest)?;
        match disk::kind(&host_path).map_err(map_io)? {
            NodeKind::Missing => Err(CallError::Guest(FsResult::PATH_NOT_FOUND)),
            NodeKind::Dir => Ok(EntryKind::Directory),
            NodeKind::File | NodeKind::Link => Ok(EntryKind::File),
        }
    }

    pub fn create_directory(&mut self, path: &str) -> Result<(), CallError> {
        let host_path = self.mutate_path(path)?;
        std::fs::create_dir(host_path).map_err(map_io)
    }

    pub fn delete_directory_recursively(&mut self, path: &str) -> Result<(), CallError> {
        let host_path = self.mutate_path(path)?;
        if disk::kind(&host_path).map_err(map_io)? != NodeKind::Dir {
            return Err(CallError::Guest(FsResult::PATH_NOT_FOUND));
        }
        disk::remove_tree(&host_path).map_err(|_| CallError::Guest(FsResult::INVALID_ARGUMENT))
    }

    pub fn open_directory(&mut self, path: &str, mode: u32) -> Result<Handle, CallError> {
        let (_, host_path) = resolve_host_path(&self.mounts, path).map_err(CallError::Guest)?;
        let Some(mode) = DirectoryMode::from_bits(mode) else {
            return Err(CallError::Guest(FsResult::OPEN_MODE));
        };
        if disk::kind(&host_path).map_err(map_io)? != NodeKind::Dir {
            return Err(CallError::Guest(FsResult::PATH_NOT_FOUND));
        }
        let listed = disk::list_dir(&host_path).map_err(map_io)?;
        let entries = listed.into_iter().filter_map(snapshot_entry).collect();
        let slot = alloc(&mut self.directories)?;
        let handle = Handle::from_raw(Handle::HOST_DIRECTORY_BASE + slot as u64);
        self.directories[slot] = Some(HostDirectory {
            handle,
            entries,
            next: 0,
            mode,
        });
        Ok(handle)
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
        let mut out = Vec::new();
        while (out.len() as i64) < max && dir.next < dir.entries.len() {
            let entry = &dir.entries[dir.next];
            dir.next += 1;
            if !visible(entry, dir.mode) {
                continue;
            }
            let size = if entry.kind == EntryKind::Directory || dir.mode.omits_file_size() {
                0
            } else {
                i64::try_from(entry.size).unwrap_or(0)
            };
            let mut guest = DirectoryEntry::new(entry.kind, size);
            if guest.set_name(entry.name.as_bytes()) {
                out.push(guest);
            }
        }
        Ok(out)
    }

    pub fn directory_count(&self, handle: Handle) -> Result<i64, CallError> {
        let slot = dir_slot(handle)?;
        let Some(dir) = self.directories.get(slot).and_then(|place| place.as_ref()) else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        let count = dir
            .entries
            .iter()
            .filter(|entry| visible(entry, dir.mode))
            .count();
        Ok(count as i64)
    }

    pub fn close_directory(&mut self, handle: Handle) -> Result<(), CallError> {
        let slot = dir_slot(handle)?;
        let Some(place) = self.directories.get_mut(slot) else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        if place.take().is_none() {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Ok(())
    }
}

fn snapshot_entry(item: disk::DirItem) -> Option<ListedEntry> {
    if item.name == "." || item.name == ".." {
        return None;
    }
    // A symlink is a guest file of size 0. A regular file keeps its length.
    let (kind, size) = match item.kind {
        NodeKind::Dir => (EntryKind::Directory, 0),
        NodeKind::File => (EntryKind::File, item.size),
        NodeKind::Link | NodeKind::Missing => (EntryKind::File, 0),
    };
    Some(ListedEntry {
        name: item.name,
        kind,
        size,
    })
}

fn visible(entry: &ListedEntry, mode: DirectoryMode) -> bool {
    if entry.name.len() > DirectoryEntry::NAME_CAP {
        return false;
    }
    match entry.kind {
        EntryKind::Directory => mode.lists_directories(),
        EntryKind::File => mode.lists_files(),
    }
}

fn dir_slot(handle: Handle) -> Result<usize, CallError> {
    match handle.classify() {
        Some(HandleClass::HostDirectory { slot }) => Ok(slot as usize),
        _ => Err(CallError::Guest(FsResult::INVALID_ARGUMENT)),
    }
}

fn alloc(dirs: &mut Vec<Option<HostDirectory>>) -> Result<usize, CallError> {
    if let Some(slot) = dirs.iter().position(|place| place.is_none()) {
        return Ok(slot);
    }
    if dirs.len() >= super::DIRECTORY_CAP {
        return Err(CallError::Host(crate::HostFault::HandleTableFull));
    }
    dirs.push(None);
    Ok(dirs.len() - 1)
}
