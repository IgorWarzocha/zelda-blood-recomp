//! Read-only game RomFS: index rows, overlays, and mount-relative paths.
//!
//! Path checks match `runtime/romfs_path.h`. The image, index, and overlay files
//! are not opened. [`RomFs::query_mount_cache_size`] is the whole of
//! `QueryMountRomCacheSize`: the host keeps no RomFS cache.

use super::{CallError, DirectoryMode, FsResult, Handle, OpenMode};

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

/// Identity recorded for an overlay file at startup. `pad` keeps the guest layout unpadded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct FileIdentity {
    pub volume: u32,
    pub pad: u32,
    pub file_id: u64,
    pub size: u64,
    pub write_time: u64,
    pub create_time: u64,
}

const _: () = assert!(core::mem::size_of::<FileIdentity>() == 40);

/// A file served in place of an index row, or appended after the index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Overlay {
    /// Index row, or `file_count + k` when the overlay adds a path.
    pub index: u64,
    pub size: u64,
    pub romfs_path: String,
    pub host_path: String,
    pub identity: FileIdentity,
    pub added: bool,
}

/// `QueryMountRomCacheSize` writes this. The host does not build a RomFS cache.
pub const MOUNT_CACHE_SIZE: u64 = 0;

/// Unloaded RomFS. Counts stay zero until an image open exists.
#[derive(Clone, Debug, Default)]
pub struct RomFs {
    image_path: Option<String>,
    file_count: u64,
    xbox_prompts_ready: bool,
    xbox_prompts_active: bool,
}

impl RomFs {
    pub fn image_path(&self) -> Option<&str> {
        self.image_path.as_deref()
    }

    pub fn file_count(&self) -> u64 {
        self.file_count
    }

    pub fn xbox_prompts_ready(&self) -> bool {
        self.xbox_prompts_ready
    }

    pub fn xbox_prompts_active(&self) -> bool {
        self.xbox_prompts_active
    }

    pub fn query_mount_cache_size(&self) -> u64 {
        let _ = self;
        MOUNT_CACHE_SIZE
    }

    /// Register a RomFS mount alias. Does not open the image.
    pub fn mount(&mut self, name: &str) -> Result<(), CallError> {
        let _ = self;
        if !mount_name_ok(name) {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    pub fn open(&self, path: &str, mode: OpenMode) -> Result<Handle, CallError> {
        let _ = path;
        if !mode.is_read_only() {
            return Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN));
        }
        Err(CallError::Unimplemented)
    }

    pub fn read(&self, handle: Handle, offset: i64, buffer: &mut [u8]) -> Result<u64, CallError> {
        let _ = buffer;
        if offset < 0 || !handle.is_romfs_file() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    pub fn size(&self, handle: Handle) -> Result<i64, CallError> {
        if !handle.is_romfs_file() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    /// The C runtime aborts on a bad handle. This stub returns [`FsResult::INVALID`].
    pub fn close(&self, handle: Handle) -> Result<(), CallError> {
        if !handle.is_romfs_file() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    pub fn entry_type(&self, path: &str) -> Result<super::EntryKind, CallError> {
        let _ = (self, path);
        Err(CallError::Unimplemented)
    }

    pub fn open_directory(&self, path: &str, mode: u32) -> Result<Handle, CallError> {
        let _ = path;
        if DirectoryMode::from_bits(mode).is_none() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    pub fn read_directory(
        &self,
        handle: Handle,
        max: i64,
    ) -> Result<Vec<super::DirectoryEntry>, CallError> {
        if max < 0 || !handle.is_romfs_directory() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    pub fn directory_count(&self, handle: Handle) -> Result<i64, CallError> {
        if !handle.is_romfs_directory() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }

    pub fn close_directory(&self, handle: Handle) -> Result<(), CallError> {
        if !handle.is_romfs_directory() {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        Err(CallError::Unimplemented)
    }
}

/// A RomFS mount name: one relative component, shorter than 32 bytes, no `:` or `/`.
pub fn mount_name_ok(name: &str) -> bool {
    name.len() < 32 && !name.contains(':') && !name.contains('/') && relative_ok(name)
}

/// RomFS-relative path: non-empty, no leading `/`, no `\`, no empty, `.`, or `..` component.
pub fn relative_ok(path: &str) -> bool {
    if path.is_empty() || path.as_bytes()[0] == b'/' || path.contains('\\') {
        return false;
    }
    path.split('/')
        .all(|part| !part.is_empty() && part != "." && part != "..")
}

/// `"<mount>:/<path>"` to the relative path.
///
/// Repeated slashes after the mount root are skipped. Traversal, backslashes,
/// and empty interior components are rejected. `None` when `mount` is empty or
/// is not the path's mount name.
pub fn relative_path<'a>(mount: &str, path: &'a str) -> Option<&'a str> {
    if mount.is_empty() || !path.starts_with(mount) {
        return None;
    }
    let rest = &path[mount.len()..];
    let bytes = rest.as_bytes();
    if bytes.len() < 2 || bytes[0] != b':' || bytes[1] != b'/' {
        return None;
    }
    let mut relative = &rest[2..];
    while let Some(stripped) = relative.strip_prefix('/') {
        relative = stripped;
    }
    relative_ok(relative).then_some(relative)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_follow_the_runtime_cases() {
        let cases = [
            ("rom:/a/b.bin", Some("a/b.bin")),
            ("rom://a/b.bin", Some("a/b.bin")),
            ("rom:///a/b.bin", Some("a/b.bin")),
            ("rom:/a", Some("a")),
            ("rom:/../main", None),
            ("rom://../a", None),
            ("rom:/a/../b", None),
            ("rom:/a/./b", None),
            ("rom:/a//b", None),
            ("rom:/a\\b", None),
            ("rom:/", None),
            ("rom://", None),
            ("rom:a", None),
            ("ro:/a", None),
            ("romx:/a", None),
            ("rom:/.", None),
            ("rom:/..", None),
            ("ROM:/a", None),
        ];
        for (path, want) in cases {
            assert_eq!(relative_path("rom", path), want, "{path}");
        }
        assert_eq!(relative_path("", ":/a"), None);
        assert_eq!(relative_path("rom", ""), None);
    }

    #[test]
    fn rom_open_refuses_writes_before_the_image() {
        let mut rom = RomFs::default();
        let mode = OpenMode::from_bits(OpenMode::READ.bits() | OpenMode::WRITE.bits()).unwrap();
        assert_eq!(
            rom.open("rom:/a", mode),
            Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN))
        );
        assert_eq!(
            rom.open("rom:/a", OpenMode::READ),
            Err(CallError::Unimplemented)
        );
        assert_eq!(rom.mount("../x"), Err(CallError::Guest(FsResult::INVALID)));
        assert_eq!(rom.mount("rom"), Err(CallError::Unimplemented));
        assert_eq!(rom.query_mount_cache_size(), 0);
        assert_eq!(rom.file_count(), 0);
    }
}
