//! One owner and mount namespace for nn::fs host overrides.

use crate::{CallError, DirectoryEntry, EntryKind, FsResult, Handle, OpenMode, WriteOption};
use crate::{host::HostFs, romfs::RomFs};

#[derive(Debug)]
pub struct FileSystem {
    pub host: HostFs,
    pub rom: RomFs,
}

impl FileSystem {
    pub fn new(rom: RomFs, host: HostFs) -> Self {
        Self { host, rom }
    }

    pub fn mount_rom(&mut self, name: &str) -> Result<(), CallError> {
        // Validate the loaded backend before publishing a mount.
        if !self.rom.loaded() {
            return Err(CallError::Host(crate::HostFault::Romfs));
        }
        self.host.mount_rom(name)?;
        self.rom.mount(name)
    }

    pub fn unmount(&mut self, name: &str) -> Result<(), CallError> {
        self.host.unmount(name)?;
        if self.rom.is_mounted(name) {
            self.rom.unmount(name)?;
        }
        Ok(())
    }

    pub fn open_file(&mut self, path: &str, mode: u32) -> Result<Handle, CallError> {
        if self.host.rom_prefix(path).is_some() {
            if mode != OpenMode::READ.bits() {
                return Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN));
            }
            self.rom.open(path, OpenMode::READ)
        } else {
            let mode =
                OpenMode::from_bits(mode).ok_or(CallError::Guest(FsResult::INVALID_ARGUMENT))?;
            self.host.open_file(path, mode)
        }
    }

    pub fn read(&self, handle: Handle, offset: i64, bytes: &mut [u8]) -> Result<u64, CallError> {
        if handle.is_romfs_file() {
            self.rom.read(handle, offset, bytes)
        } else {
            self.host.read(handle, offset, bytes)
        }
    }

    pub fn read_exact(
        &self,
        handle: Handle,
        offset: i64,
        bytes: &mut [u8],
    ) -> Result<(), CallError> {
        if self.read(handle, offset, bytes)? != bytes.len() as u64 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Ok(())
    }

    pub fn file_size(&self, handle: Handle) -> Result<i64, CallError> {
        if handle.is_romfs_file() {
            self.rom.size(handle)
        } else {
            self.host.file_size(handle)
        }
    }

    pub fn close_file(&mut self, handle: Handle) -> Result<(), CallError> {
        if handle.is_romfs_file() {
            self.rom.close(handle)
        } else {
            self.host.close_file(handle)
        }
    }

    pub fn flush_file(&self, handle: Handle) -> Result<(), CallError> {
        self.host.flush_file(handle)
    }

    pub fn write(
        &mut self,
        handle: Handle,
        offset: i64,
        bytes: &[u8],
        option: WriteOption,
    ) -> Result<(), CallError> {
        self.host.write(handle, offset, bytes, option)
    }

    pub fn set_file_size(&mut self, handle: Handle, size: i64) -> Result<(), CallError> {
        self.host.set_file_size(handle, size)
    }

    pub fn entry_type(&self, path: &str) -> Result<EntryKind, CallError> {
        if self.host.rom_prefix(path).is_some() {
            self.rom.entry_type(path)
        } else {
            self.host.entry_type(path)
        }
    }

    pub fn open_directory(&mut self, path: &str, mode: u32) -> Result<Handle, CallError> {
        if self.host.rom_prefix(path).is_some() {
            self.rom.open_directory(path, mode)
        } else {
            self.host.open_directory(path, mode)
        }
    }

    pub fn read_directory(
        &mut self,
        handle: Handle,
        max: i64,
    ) -> Result<Vec<DirectoryEntry>, CallError> {
        if handle.is_romfs_directory() {
            self.rom.read_directory(handle, max)
        } else {
            self.host.read_directory(handle, max)
        }
    }

    pub fn directory_count(&self, handle: Handle) -> Result<i64, CallError> {
        if handle.is_romfs_directory() {
            self.rom.directory_count(handle)
        } else {
            self.host.directory_count(handle)
        }
    }

    pub fn close_directory(&mut self, handle: Handle) -> Result<(), CallError> {
        if handle.is_romfs_directory() {
            self.rom.close_directory(handle)
        } else {
            self.host.close_directory(handle)
        }
    }
}
