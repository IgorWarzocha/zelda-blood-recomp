//! Read-only game RomFS: index rows, overlays, and mount-relative paths.
//!
//! The caller passes index bytes and the image path, or a prepared directory
//! ([`RomFs::open_prepared`]). This module does not search for a game dump.
//! Resolution heap growth stays with the resolution crate.

mod dir;
mod discover;
mod error;
mod handles;
mod index;
mod listing;
mod load;
mod manifest;
mod manifest_json;
mod options;
mod overlay;
mod path;
mod prepared;
mod proof;

pub use error::LoadError;
pub use options::{IndexExpectation, LoadOptions, Patches, VerifyMode};
pub use overlay::{FileIdentity, Overlay};
pub use path::{mount_name_ok, relative_ok, relative_path};

use std::fs::File;

use crate::Handle;

/// `QueryMountRomCacheSize` writes this. The host keeps no RomFS cache.
pub const MOUNT_CACHE_SIZE: u64 = 0;

/// One row of the RomFS index. Layout is 24 bytes, matching `romfs.c`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct IndexEntry {
    pub offset: u64,
    pub size: u64,
    pub name: u32,
    pub len: u32,
}

const _: () = assert!(core::mem::size_of::<IndexEntry>() == 24);

/// Loaded or empty RomFS. File slot 0 is never issued.
#[derive(Debug)]
pub struct RomFs {
    index: Option<index::ImageIndex>,
    image: Option<File>,
    image_path: Option<String>,
    overlays: Vec<Overlay>,
    added: Vec<String>,
    aliases: Vec<String>,
    files: Vec<Option<handles::OpenRom>>,
    directories: Vec<Option<dir::RomDir>>,
    free_files: Vec<u32>,
    free_dirs: Vec<u32>,
    xbox_prompts_ready: bool,
    xbox_prompts_active: bool,
}

impl Default for RomFs {
    fn default() -> Self {
        Self {
            index: None,
            image: None,
            image_path: None,
            overlays: Vec::new(),
            added: Vec::new(),
            aliases: Vec::new(),
            files: vec![None],
            directories: Vec::new(),
            free_files: Vec::new(),
            free_dirs: Vec::new(),
            xbox_prompts_ready: false,
            xbox_prompts_active: false,
        }
    }
}

impl RomFs {
    pub fn image_path(&self) -> Option<&str> {
        self.image_path.as_deref()
    }

    pub fn file_count(&self) -> u64 {
        self.index
            .as_ref()
            .map(index::ImageIndex::file_count)
            .unwrap_or(0)
    }

    pub fn xbox_prompts_ready(&self) -> bool {
        self.xbox_prompts_ready
    }

    pub fn xbox_prompts_active(&self) -> bool {
        self.xbox_prompts_active
    }

    pub fn overlays(&self) -> &[Overlay] {
        &self.overlays
    }

    pub fn query_mount_cache_size(&self) -> u64 {
        let _ = self;
        MOUNT_CACHE_SIZE
    }

    /// Path bytes, image offset, and size of one index row.
    ///
    /// The path has no trailing NUL. Bytes that are not UTF-8 stay intact.
    pub fn entry(&self, index: u64) -> Option<(&[u8], u64, u64)> {
        let image = self.index.as_ref()?;
        if index >= image.file_count() {
            return None;
        }
        let row = image.row(index);
        Some((image.name(index), row.offset, row.size))
    }

    pub fn mount(&mut self, name: &str) -> Result<(), crate::CallError> {
        if !mount_name_ok(name) {
            return Err(crate::CallError::Guest(crate::FsResult::INVALID));
        }
        if !self.aliases.iter().any(|have| have == name) {
            self.aliases.push(name.to_owned());
        }
        Ok(())
    }

    pub fn unmount(&mut self, name: &str) -> Result<(), crate::CallError> {
        let Some(pos) = self.aliases.iter().position(|have| have == name) else {
            return Err(crate::CallError::Guest(crate::FsResult::PATH_NOT_FOUND));
        };
        self.aliases.remove(pos);
        Ok(())
    }

    pub fn is_mounted(&self, name: &str) -> bool {
        self.aliases.iter().any(|have| have == name)
    }

    pub(crate) fn loaded(&self) -> bool {
        self.index.is_some()
    }
}

/// `romfs_size` and directory entries cast this width with `(int64_t)`.
pub(crate) fn guest_file_size(size: u64) -> i64 {
    size as i64
}

#[cfg(test)]
mod index_tests;
#[cfg(test)]
mod listing_tests;
#[cfg(test)]
mod overlay_tests;
#[cfg(test)]
mod read_tests;
