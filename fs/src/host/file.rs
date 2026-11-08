//! Host file handles. Reads and writes are positional.

use std::fs::{File, OpenOptions};

use crate::disk::{self, NodeKind};
use crate::result::map_io;
use crate::{CallError, FsResult, Handle, HandleClass, HostFault, OpenMode};

use super::path::{resolve_host_path, MountKind};
use super::HostFs;

/// One open host file, without its descriptor.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostFile {
    pub handle: Handle,
    pub mode: OpenMode,
    pub on_save_mount: bool,
}

pub(crate) struct OpenHost {
    pub meta: HostFile,
    pub file: File,
}

impl std::fmt::Debug for OpenHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenHost")
            .field("meta", &self.meta)
            .finish_non_exhaustive()
    }
}

impl HostFs {
    pub fn open_files(&self) -> impl Iterator<Item = &HostFile> {
        self.files
            .iter()
            .filter_map(|slot| slot.as_ref().map(|open| &open.meta))
    }

    pub fn open_file(&mut self, path: &str, mode: OpenMode) -> Result<Handle, CallError> {
        let (kind, host_path) = resolve_host_path(&self.mounts, path).map_err(CallError::Guest)?;
        let file_type = open_file_type(&host_path)?;
        // Directories and symlinks are not files. A read-only save refuses a
        // write only after that. Sockets and fifos then fail the regular-file test.
        if file_type.is_symlink() || file_type.is_dir() {
            return Err(CallError::Guest(FsResult::PATH_NOT_FOUND));
        }
        if kind == MountKind::SaveReadOnly && mode.contains(OpenMode::WRITE) {
            return Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN));
        }
        if !file_type.is_file() {
            return Err(CallError::Guest(FsResult::PATH_NOT_FOUND));
        }
        let file = open_unix(&host_path, mode).map_err(map_io)?;
        let on_save = kind == MountKind::Save && mode.contains(OpenMode::WRITE);
        let slot = alloc(&mut self.files)?;
        let handle = Handle::from_raw(Handle::HOST_FILE_BASE + slot as u64);
        self.files[slot] = Some(OpenHost {
            meta: HostFile {
                handle,
                mode,
                on_save_mount: on_save,
            },
            file,
        });
        if on_save {
            self.begin_writer();
        }
        Ok(handle)
    }

    pub fn close_file(&mut self, handle: Handle) -> Result<(), CallError> {
        let slot = file_slot(handle)?;
        let Some(open) = self.files.get_mut(slot).and_then(|place| place.take()) else {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        };
        let on_save = open.meta.on_save_mount;
        drop(open);
        if on_save {
            self.end_writer();
        }
        Ok(())
    }

    pub fn create_file(&mut self, path: &str, size: i64) -> Result<(), CallError> {
        // Path result and save dirty state are fixed before the size is checked.
        let host_path = self.mutate_path(path)?;
        if size < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(host_path)
            .map_err(map_io)?;
        if size > 0 {
            file.set_len(size as u64).map_err(map_io)?;
        }
        Ok(())
    }

    pub fn delete_file(&mut self, path: &str) -> Result<(), CallError> {
        let host_path = self.mutate_path(path)?;
        match disk::kind(&host_path).map_err(map_io)? {
            NodeKind::Missing => Err(CallError::Guest(FsResult::PATH_NOT_FOUND)),
            NodeKind::Dir => Err(CallError::Guest(FsResult::INVALID_ARGUMENT)),
            NodeKind::File | NodeKind::Link => std::fs::remove_file(host_path).map_err(map_io),
        }
    }

    pub fn rename_file(&mut self, from: &str, to: &str) -> Result<(), CallError> {
        let from_host = self.mutate_path(from)?;
        let (_, to_host) = resolve_host_path(&self.mounts, to).map_err(CallError::Guest)?;
        let from_label = super::path::mount_label(from).map_err(CallError::Guest)?;
        let to_label = super::path::mount_label(to).map_err(CallError::Guest)?;
        if from_label != to_label {
            return Err(CallError::Guest(FsResult::INVALID_PATH));
        }
        if disk::kind(&to_host).map_err(map_io)? != NodeKind::Missing {
            return Err(CallError::Guest(FsResult::ALREADY_EXISTS));
        }
        disk::rename_path(&from_host, &to_host).map_err(map_io)
    }

    pub(crate) fn sync_open_writers(&self) -> Result<(), CallError> {
        for slot in &self.files {
            if let Some(open) = slot {
                if open.meta.mode.contains(OpenMode::WRITE) {
                    open.file
                        .sync_all()
                        .map_err(|_| CallError::Host(HostFault::Storage))?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn open_ref(&self, slot: usize) -> Result<&OpenHost, CallError> {
        self.files
            .get(slot)
            .and_then(|place| place.as_ref())
            .ok_or(CallError::Guest(FsResult::INVALID_ARGUMENT))
    }

    pub(crate) fn open_mut(&mut self, slot: usize) -> Result<&mut OpenHost, CallError> {
        self.files
            .get_mut(slot)
            .and_then(|place| place.as_mut())
            .ok_or(CallError::Guest(FsResult::INVALID_ARGUMENT))
    }
}

pub(crate) fn file_slot(handle: Handle) -> Result<usize, CallError> {
    match handle.classify() {
        Some(HandleClass::HostFile { slot }) => Ok(slot as usize),
        _ => Err(CallError::Guest(FsResult::INVALID_ARGUMENT)),
    }
}

fn alloc(files: &mut Vec<Option<OpenHost>>) -> Result<usize, CallError> {
    if let Some(slot) = files.iter().position(|place| place.is_none()) {
        return Ok(slot);
    }
    if files.len() >= super::FILE_CAP {
        return Err(CallError::Host(HostFault::HandleTableFull));
    }
    files.push(None);
    Ok(files.len() - 1)
}

fn open_file_type(path: &std::path::Path) -> Result<std::fs::FileType, CallError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
        }
        Err(err) => Err(map_io(err)),
    }
}

fn open_unix(path: &std::path::Path, mode: OpenMode) -> std::io::Result<File> {
    OpenOptions::new()
        .read(mode.contains(OpenMode::READ))
        .write(mode.contains(OpenMode::WRITE))
        .open(path)
}
