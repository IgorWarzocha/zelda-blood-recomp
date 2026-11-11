//! RomFS file handles. Slot 0 stays empty.

use std::fs::File;
use std::os::unix::fs::FileExt;

use crate::{CallError, FsResult, Handle, HandleClass, HostFault, OpenMode};

use super::RomFs;
use super::manifest::same_identity;
use super::overlay::{self, find_added};
use super::path::file_relative;
use crate::disk;

pub(crate) struct OpenRom {
    size: u64,
    base: u64,
    overlay: Option<File>,
}

impl std::fmt::Debug for OpenRom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenRom")
            .field("size", &self.size)
            .field("base", &self.base)
            .field("overlay", &self.overlay.is_some())
            .finish()
    }
}

pub(crate) struct Located {
    pub(super) size: u64,
    pub(super) base: u64,
    pub(super) overlay: Option<(String, super::overlay::FileIdentity, [u8; 32])>,
}

impl RomFs {
    pub fn open(&mut self, path: &str, mode: OpenMode) -> Result<Handle, CallError> {
        if !mode.is_read_only() {
            return Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN));
        }
        if !self.loaded() {
            return Err(CallError::Host(HostFault::Romfs));
        }
        let relative =
            file_relative(&self.aliases, path).ok_or(CallError::Guest(FsResult::PATH_NOT_FOUND))?;
        let located = self
            .locate(relative)
            .ok_or(CallError::Guest(FsResult::PATH_NOT_FOUND))?;
        let overlay = open_overlay(located.overlay)?;
        let slot = alloc_file(&mut self.files, &mut self.free_files)?;
        self.prefetch_scene(relative);
        self.files[slot] = Some(OpenRom {
            size: located.size,
            base: located.base,
            overlay,
        });
        Ok(Handle::from_raw(Handle::ROMFS_FILE_BASE + slot as u64))
    }

    pub fn read(&self, handle: Handle, offset: i64, buffer: &mut [u8]) -> Result<u64, CallError> {
        if offset < 0 {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        let slot = rom_slot(handle)?;
        let (overlay, base, size) = {
            let open = self.rom_ref(slot)?;
            (open.overlay.is_some(), open.base, open.size)
        };
        let start = offset as u64;
        if start > size {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        let want = (size - start).min(buffer.len() as u64) as usize;
        if want == 0 {
            return Ok(0);
        }
        let started = self.prefetch.started();
        let result = if overlay {
            let file = self
                .files
                .get(slot)
                .and_then(|place| place.as_ref())
                .and_then(|open| open.overlay.as_ref())
                .ok_or(CallError::Host(HostFault::Romfs))?;
            file.read_exact_at(&mut buffer[..want], start)
                .map_err(|_| CallError::Host(HostFault::Romfs))
        } else {
            let at = base
                .checked_add(start)
                .ok_or(CallError::Host(HostFault::Romfs))?;
            let image = self
                .image
                .as_ref()
                .ok_or(CallError::Host(HostFault::Romfs))?;
            image
                .read_exact_at(&mut buffer[..want], at)
                .map_err(|_| CallError::Host(HostFault::Romfs))
        };
        self.prefetch.read_done(
            started,
            if result.is_ok() { want } else { 0 },
            result.is_err(),
        );
        result?;
        Ok(want as u64)
    }

    pub fn size(&self, handle: Handle) -> Result<i64, CallError> {
        let open = self.rom_ref(rom_slot(handle)?)?;
        Ok(super::guest_file_size(open.size))
    }

    pub fn close(&mut self, handle: Handle) -> Result<(), CallError> {
        let slot = rom_slot(handle)?;
        let Some(place) = self.files.get_mut(slot) else {
            return Err(CallError::Guest(FsResult::INVALID));
        };
        if place.take().is_none() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        if slot != 0 {
            self.free_files.push(slot as u32);
        }
        Ok(())
    }

    pub(crate) fn locate(&self, relative: &str) -> Option<Located> {
        let index = self.index.as_ref()?;
        let file_index = if let Some(found) = index.find(relative) {
            found
        } else if let Some(added) = find_added(&self.added, relative) {
            index.file_count() + added as u64
        } else {
            return None;
        };
        if let Some(slot) = overlay::slot(&self.overlays, file_index) {
            let overlay = &self.overlays[slot];
            return Some(Located {
                size: overlay.size,
                base: 0,
                overlay: Some((overlay.host_path.clone(), overlay.identity, overlay.digest)),
            });
        }
        // An added file's bytes live only in its overlay. A missing one is not
        // an image read at offset zero.
        if file_index >= index.file_count() {
            return None;
        }
        let row = index.row(file_index);
        Some(Located {
            size: row.size,
            base: row.offset,
            overlay: None,
        })
    }

    fn rom_ref(&self, slot: usize) -> Result<&OpenRom, CallError> {
        self.files
            .get(slot)
            .and_then(|place| place.as_ref())
            .ok_or(CallError::Guest(FsResult::INVALID))
    }
}

pub(super) fn open_overlay(
    overlay: Option<(String, super::overlay::FileIdentity, [u8; 32])>,
) -> Result<Option<File>, CallError> {
    let Some((path, expect, digest)) = overlay else {
        return Ok(None);
    };
    let file = File::open(path).map_err(|_| CallError::Host(HostFault::OverlayChanged))?;
    let id = disk::identity(&file).map_err(|_| CallError::Host(HostFault::OverlayChanged))?;
    if !same_identity(&id, &expect) {
        return Err(CallError::Host(HostFault::OverlayChanged));
    }
    let got = disk::hash_file(&file, 0, id.size)
        .map_err(|_| CallError::Host(HostFault::OverlayChanged))?;
    if got != digest {
        return Err(CallError::Host(HostFault::OverlayChanged));
    }
    Ok(Some(file))
}

fn rom_slot(handle: Handle) -> Result<usize, CallError> {
    match handle.classify() {
        Some(HandleClass::RomfsFile { slot }) if slot != 0 => Ok(slot as usize),
        _ => Err(CallError::Guest(FsResult::INVALID)),
    }
}

fn alloc_file(files: &mut Vec<Option<OpenRom>>, free: &mut Vec<u32>) -> Result<usize, CallError> {
    if let Some(slot) = free.pop() {
        return Ok(slot as usize);
    }
    if files.len() >= Handle::ROMFS_FILE_SLOTS as usize {
        return Err(CallError::Host(HostFault::HandleTableFull));
    }
    let slot = files.len();
    files.push(None);
    Ok(slot)
}
