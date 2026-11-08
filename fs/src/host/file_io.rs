//! Positional reads and writes on an open host file.

use std::os::unix::fs::FileExt;

use crate::result::map_io;
use crate::{CallError, FsResult, Handle, HostFault, OpenMode, WriteOption};

use super::file::file_slot;
use super::HostFs;

impl HostFs {
    pub fn read(&self, handle: Handle, offset: i64, buffer: &mut [u8]) -> Result<u64, CallError> {
        if offset < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let open = self.open_ref(file_slot(handle)?)?;
        if !open.meta.mode.contains(OpenMode::READ) {
            return Err(CallError::Guest(FsResult::OPEN_MODE));
        }
        read_some(&open.file, offset as u64, buffer)
    }

    pub fn write(
        &mut self,
        handle: Handle,
        offset: i64,
        data: &[u8],
        option: WriteOption,
    ) -> Result<(), CallError> {
        if offset < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let slot = file_slot(handle)?;
        let (mode, on_save, len) = {
            let open = self.open_ref(slot)?;
            let len = open
                .file
                .metadata()
                .map_err(|_| CallError::Host(HostFault::Storage))?
                .len();
            (open.meta.mode, open.meta.on_save_mount, len)
        };
        if !mode.contains(OpenMode::WRITE) {
            return Err(CallError::Guest(FsResult::OPEN_MODE));
        }
        let end = (offset as u64)
            .checked_add(data.len() as u64)
            .ok_or(CallError::Guest(FsResult::INVALID_ARGUMENT))?;
        if end > len && !mode.contains(OpenMode::APPEND) {
            return Err(CallError::Guest(FsResult::APPEND_REQUIRED));
        }
        if on_save {
            self.touch_save();
        }
        let open = self.open_mut(slot)?;
        open.file
            .write_all_at(data, offset as u64)
            .map_err(|_| CallError::Host(HostFault::Storage))?;
        if option.flush() {
            open.file
                .sync_all()
                .map_err(|_| CallError::Host(HostFault::Storage))?;
        }
        Ok(())
    }

    pub fn file_size(&self, handle: Handle) -> Result<i64, CallError> {
        let open = self.open_ref(file_slot(handle)?)?;
        let len = open
            .file
            .metadata()
            .map_err(|_| CallError::Host(HostFault::Storage))?
            .len();
        i64::try_from(len).map_err(|_| CallError::Guest(FsResult::INVALID_ARGUMENT))
    }

    pub fn set_file_size(&mut self, handle: Handle, size: i64) -> Result<(), CallError> {
        if size < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let slot = file_slot(handle)?;
        let (mode, on_save) = {
            let open = self.open_ref(slot)?;
            (open.meta.mode, open.meta.on_save_mount)
        };
        if !mode.contains(OpenMode::WRITE) {
            return Err(CallError::Guest(FsResult::OPEN_MODE));
        }
        if on_save {
            self.touch_save();
        }
        self.open_mut(slot)?
            .file
            .set_len(size as u64)
            .map_err(map_io)
    }

    pub fn flush_file(&self, handle: Handle) -> Result<(), CallError> {
        let open = self.open_ref(file_slot(handle)?)?;
        if open.meta.mode.contains(OpenMode::WRITE) {
            open.file
                .sync_all()
                .map_err(|_| CallError::Host(HostFault::Storage))?;
        }
        Ok(())
    }
}

fn read_some(file: &std::fs::File, offset: u64, buffer: &mut [u8]) -> Result<u64, CallError> {
    let mut done = 0usize;
    while done < buffer.len() {
        let at = offset
            .checked_add(done as u64)
            .ok_or(CallError::Guest(FsResult::INVALID_ARGUMENT))?;
        let got = file
            .read_at(&mut buffer[done..], at)
            .map_err(|_| CallError::Host(HostFault::Storage))?;
        if got == 0 {
            break;
        }
        done += got;
    }
    Ok(done as u64)
}
