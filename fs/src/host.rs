//! Writable profile storage: save, temporary, and cache mounts, plus RomFS alias names.
//!
//! Mount lookup and path checks are pure. Creating directories, opening files,
//! and Commit are unimplemented, so a call cannot change the profile directory.
//! RomFS aliases share one read-only image. The image itself lives in [`super::romfs`].

use std::path::{Path, PathBuf};

use super::save::SaveActivity;
use super::{
    AccountUid, ApplicationId, CallError, DirectoryEntry, DirectoryMode, EntryKind, FsResult,
    Handle, OpenMode, WriteOption,
};

pub const MOUNT_CAP: usize = 16;
pub const FILE_CAP: usize = 1024;
pub const DIRECTORY_CAP: usize = 256;
pub const PATH_CAP: usize = 1100;
pub const CACHE_LIST_CAP: usize = 64;

/// `M_SAVE` is the working copy. `M_SAVE_RO` is the committed save and refuses writes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MountKind {
    Save,
    Temporary,
    Cache,
    SaveReadOnly,
    Rom,
}

/// Mount name stored by the host table: non-empty, shorter than 32 bytes, no `:` or `/`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MountName(String);

impl MountName {
    pub fn parse(name: &str) -> Option<Self> {
        if name.is_empty() || name.len() >= 32 || name.contains(':') || name.contains('/') {
            None
        } else {
            Some(Self(name.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Mount {
    pub kind: MountKind,
    pub name: MountName,
    /// Host directory for this mount. Empty for [`MountKind::Rom`].
    pub root: PathBuf,
}

/// One open host file. The platform file is not opened in this scaffold.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostFile {
    pub handle: Handle,
    pub mode: OpenMode,
    pub on_save_mount: bool,
}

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

/// Guest `nn::fs::CacheStorageInfo`. `index` is the cache directory name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(C)]
pub struct CacheStorageInfo {
    pub index: i32,
    reserved: [u8; 0x1c],
}

const _: () = assert!(core::mem::size_of::<CacheStorageInfo>() == 0x20);

impl CacheStorageInfo {
    pub const fn new(index: i32) -> Self {
        Self {
            index,
            reserved: [0; 0x1c],
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheList {
    pub indexes: Vec<i32>,
    pub next: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProfileError {
    /// `fs_host_set_profile` after the first storage mount.
    AlreadyInUse,
    Empty,
}

/// Host filesystem. `set_profile` only records a path. The directory is not created.
#[derive(Debug, Default)]
pub struct HostFs {
    profile: Option<PathBuf>,
    storage_ready: bool,
    mounts: Vec<Mount>,
    files: Vec<HostFile>,
    directories: Vec<HostDirectory>,
    cache_lists: Vec<CacheList>,
    save_activity: SaveActivity,
}

impl HostFs {
    pub fn profile(&self) -> Option<&Path> {
        self.profile.as_deref()
    }

    pub fn storage_ready(&self) -> bool {
        self.storage_ready
    }

    pub fn mounts(&self) -> &[Mount] {
        &self.mounts
    }

    pub fn open_files(&self) -> &[HostFile] {
        &self.files
    }

    pub fn open_directories(&self) -> &[HostDirectory] {
        &self.directories
    }

    pub fn cache_lists(&self) -> &[CacheList] {
        &self.cache_lists
    }

    pub fn save_activity(&self) -> SaveActivity {
        self.save_activity
    }

    pub fn set_profile(&mut self, dir: &Path) -> Result<(), ProfileError> {
        if self.storage_ready {
            return Err(ProfileError::AlreadyInUse);
        }
        if dir.as_os_str().is_empty() {
            return Err(ProfileError::Empty);
        }
        self.profile = Some(dir.to_path_buf());
        Ok(())
    }

    /// Length of a mounted RomFS name at the start of `path`, before `:`.
    pub fn rom_prefix<'a>(&self, path: &'a str) -> Option<&'a str> {
        rom_prefix(&self.mounts, path)
    }

    pub fn mount_save(&mut self, name: &str, uid: AccountUid) -> Result<(), CallError> {
        let _ = uid;
        self.begin_mount(name)
    }

    pub fn mount_save_read_only(
        &mut self,
        name: &str,
        application: ApplicationId,
        uid: AccountUid,
    ) -> Result<(), CallError> {
        let _ = (application, uid);
        self.begin_mount(name)
    }

    pub fn mount_temporary(&mut self, name: &str) -> Result<(), CallError> {
        self.begin_mount(name)
    }

    pub fn mount_cache(&mut self, name: &str, index: i32) -> Result<(), CallError> {
        let _ = index;
        self.begin_mount(name)
    }

    /// Record a RomFS alias. Same-name Rom aliases would succeed. The image is not opened.
    pub fn mount_rom(&mut self, name: &str) -> Result<(), CallError> {
        if !super::romfs::mount_name_ok(name) {
            return Err(CallError::Guest(FsResult::INVALID));
        }
        let _ = MountName::parse(name);
        Err(CallError::Unimplemented)
    }

    pub fn unmount(&mut self, name: &str) -> Result<(), CallError> {
        let _ = name;
        Err(CallError::Unimplemented)
    }

    pub fn commit(&mut self, name: &str) -> Result<(), CallError> {
        let _ = name;
        Err(CallError::Unimplemented)
    }

    pub fn ensure_save_data(&self, uid: AccountUid) -> Result<(), CallError> {
        let _ = uid;
        Err(CallError::Unimplemented)
    }

    pub fn save_data_exists(
        &self,
        application: ApplicationId,
        uid: AccountUid,
    ) -> Result<bool, CallError> {
        let _ = (application, uid);
        Err(CallError::Unimplemented)
    }

    pub fn open_file(&mut self, path: &str, mode: OpenMode) -> Result<Handle, CallError> {
        let (kind, _) = self.prepare_host_path(path)?;
        if kind == MountKind::SaveReadOnly && mode.contains(OpenMode::WRITE) {
            return Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN));
        }
        let _ = &self.files;
        Err(CallError::Unimplemented)
    }

    pub fn read(&self, handle: Handle, offset: i64, buffer: &mut [u8]) -> Result<u64, CallError> {
        let _ = buffer;
        self.host_file(handle, offset)?;
        Err(CallError::Unimplemented)
    }

    pub fn write(
        &mut self,
        handle: Handle,
        offset: i64,
        data: &[u8],
        option: WriteOption,
    ) -> Result<(), CallError> {
        let _ = (data, option);
        self.host_file(handle, offset)?;
        Err(CallError::Unimplemented)
    }

    pub fn file_size(&self, handle: Handle) -> Result<i64, CallError> {
        self.host_file(handle, 0)?;
        Err(CallError::Unimplemented)
    }

    pub fn set_file_size(&mut self, handle: Handle, size: i64) -> Result<(), CallError> {
        if size < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        self.host_file(handle, 0)?;
        Err(CallError::Unimplemented)
    }

    pub fn flush_file(&self, handle: Handle) -> Result<(), CallError> {
        self.host_file(handle, 0)?;
        Err(CallError::Unimplemented)
    }

    pub fn close_file(&mut self, handle: Handle) -> Result<(), CallError> {
        self.host_file(handle, 0)?;
        Err(CallError::Unimplemented)
    }

    pub fn create_file(&mut self, path: &str, size: i64) -> Result<(), CallError> {
        if size < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        self.prepare_host_path(path)?;
        Err(CallError::Unimplemented)
    }

    pub fn delete_file(&mut self, path: &str) -> Result<(), CallError> {
        self.prepare_host_path(path)?;
        Err(CallError::Unimplemented)
    }

    pub fn rename_file(&mut self, from: &str, to: &str) -> Result<(), CallError> {
        self.prepare_host_path(from)?;
        self.prepare_host_path(to)?;
        Err(CallError::Unimplemented)
    }

    pub fn create_directory(&mut self, path: &str) -> Result<(), CallError> {
        self.prepare_host_path(path)?;
        Err(CallError::Unimplemented)
    }

    pub fn delete_directory_recursively(&mut self, path: &str) -> Result<(), CallError> {
        self.prepare_host_path(path)?;
        Err(CallError::Unimplemented)
    }

    pub fn open_directory(&mut self, path: &str, mode: u32) -> Result<Handle, CallError> {
        if DirectoryMode::from_bits(mode).is_none() {
            return Err(CallError::Guest(FsResult::OPEN_MODE));
        }
        self.prepare_host_path(path)?;
        let _ = &self.directories;
        Err(CallError::Unimplemented)
    }

    pub fn read_directory(
        &mut self,
        handle: Handle,
        max: i64,
    ) -> Result<Vec<DirectoryEntry>, CallError> {
        if max < 0
            || !matches!(
                handle.classify(),
                Some(super::HandleClass::HostDirectory { .. })
            )
        {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Err(CallError::Unimplemented)
    }

    pub fn directory_count(&self, handle: Handle) -> Result<i64, CallError> {
        if !matches!(
            handle.classify(),
            Some(super::HandleClass::HostDirectory { .. })
        ) {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Err(CallError::Unimplemented)
    }

    pub fn close_directory(&mut self, handle: Handle) -> Result<(), CallError> {
        if !matches!(
            handle.classify(),
            Some(super::HandleClass::HostDirectory { .. })
        ) {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Err(CallError::Unimplemented)
    }

    pub fn create_cache(&mut self, index: i32, size: i64, journal: i64) -> Result<(), CallError> {
        if index < 0 || size < 0 || journal < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Err(CallError::Unimplemented)
    }

    pub fn delete_cache(&mut self, index: i32) -> Result<(), CallError> {
        let _ = index;
        Err(CallError::Unimplemented)
    }

    pub fn open_cache_list(&mut self) -> Result<u64, CallError> {
        let _ = &self.cache_lists;
        Err(CallError::Unimplemented)
    }

    pub fn read_cache_list(
        &mut self,
        handle: u64,
        max: i32,
    ) -> Result<Vec<CacheStorageInfo>, CallError> {
        let _ = handle;
        if max < 0 {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        Err(CallError::Unimplemented)
    }

    pub fn close_cache_list(&mut self, handle: u64) -> Result<(), CallError> {
        let _ = handle;
        Err(CallError::Unimplemented)
    }

    /// `nn::fs::SetPriorityOnCurrentThread`. Host I/O is not ordered by this value.
    pub fn set_priority(&self, priority: i32) {
        let _ = (self, priority);
    }

    fn begin_mount(&mut self, name: &str) -> Result<(), CallError> {
        if MountName::parse(name).is_none() {
            return Err(CallError::Guest(FsResult::INVALID_ARGUMENT));
        }
        let _ = &self.profile;
        Err(CallError::Unimplemented)
    }

    fn prepare_host_path(&self, path: &str) -> Result<(MountKind, PathBuf), CallError> {
        resolve_host_path(&self.mounts, path).map_err(CallError::Guest)
    }

    #[cfg(test)]
    fn push_mount(&mut self, mount: Mount) {
        self.mounts.push(mount);
    }

    /// In-range host file handles are accepted. The slot table is not opened here.
    fn host_file(&self, handle: Handle, offset: i64) -> Result<(), CallError> {
        if offset < 0 || !matches!(handle.classify(), Some(super::HandleClass::HostFile { .. })) {
            Err(CallError::Guest(FsResult::INVALID_ARGUMENT))
        } else {
            Ok(())
        }
    }
}

/// A host component: not empty, `.`, or `..`, no trailing dot or space, no reserved byte.
pub fn path_component_ok(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || name == "." || name == ".." {
        return false;
    }
    if bytes[bytes.len() - 1] == b'.' || bytes[bytes.len() - 1] == b' ' {
        return false;
    }
    bytes
        .iter()
        .all(|byte| *byte >= 32 && !br#"\:*?"<>|"#.contains(byte))
}

pub fn rom_prefix<'a>(mounts: &[Mount], path: &'a str) -> Option<&'a str> {
    let colon = path.find(':')?;
    if colon == 0 || colon >= 32 {
        return None;
    }
    let name = &path[..colon];
    mounts
        .iter()
        .any(|mount| mount.kind == MountKind::Rom && mount.name.as_str() == name)
        .then_some(name)
}

/// `"name:/a/b"` against `mounts`. RomFS aliases are not host directories.
pub fn resolve_host_path(mounts: &[Mount], path: &str) -> Result<(MountKind, PathBuf), FsResult> {
    let Some(colon) = path.find(':') else {
        return Err(FsResult::INVALID_PATH);
    };
    let bytes = path.as_bytes();
    if colon + 1 >= bytes.len() || bytes[colon + 1] != b'/' {
        return Err(FsResult::INVALID_PATH);
    }
    let name = &path[..colon];
    let Some(mount) = mounts.iter().find(|mount| mount.name.as_str() == name) else {
        return Err(FsResult::PATH_NOT_FOUND);
    };
    if mount.kind == MountKind::Rom {
        return Err(FsResult::UNSUPPORTED_OPEN);
    }
    let root = join_host(&mount.root, &path[colon + 1..])?;
    Ok((mount.kind, root))
}

fn join_host(root: &Path, rest: &str) -> Result<PathBuf, FsResult> {
    let bytes = rest.as_bytes();
    if bytes.first() != Some(&b'/') {
        return Err(FsResult::INVALID_PATH);
    }
    let mut out = root.to_path_buf();
    let mut index = 1;
    while index < bytes.len() {
        let start = index;
        while index < bytes.len() && bytes[index] != b'/' {
            index += 1;
        }
        let part = &rest[start..index];
        let has_slash = index < bytes.len();
        if has_slash {
            index += 1;
        }
        if part.is_empty() && !has_slash {
            break;
        }
        if !path_component_ok(part) {
            return Err(FsResult::INVALID_PATH);
        }
        out.push(part);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::AccountUid;
    use super::*;

    fn mount(name: &str, kind: MountKind, root: &str) -> Mount {
        Mount {
            kind,
            name: MountName::parse(name).unwrap(),
            root: PathBuf::from(root),
        }
    }

    #[test]
    fn host_paths_stay_inside_the_mount() {
        let mounts = [mount("save", MountKind::Save, "/profile/save-tx/work")];
        assert_eq!(
            resolve_host_path(&mounts, "save:/slot/file").unwrap(),
            (
                MountKind::Save,
                PathBuf::from("/profile/save-tx/work/slot/file")
            )
        );
        assert_eq!(
            resolve_host_path(&mounts, "save:/").unwrap().1,
            PathBuf::from("/profile/save-tx/work")
        );
        assert_eq!(
            resolve_host_path(&mounts, "save:/a/").unwrap().1,
            PathBuf::from("/profile/save-tx/work/a")
        );
        assert_eq!(
            resolve_host_path(&mounts, "missing:/a"),
            Err(FsResult::PATH_NOT_FOUND)
        );
        assert_eq!(
            resolve_host_path(&mounts, "save:file"),
            Err(FsResult::INVALID_PATH)
        );
        assert_eq!(
            resolve_host_path(&mounts, "save://a"),
            Err(FsResult::INVALID_PATH)
        );
        assert_eq!(
            resolve_host_path(&mounts, "save:/../a"),
            Err(FsResult::INVALID_PATH)
        );
        assert_eq!(
            resolve_host_path(&mounts, "save:/a./b"),
            Err(FsResult::INVALID_PATH)
        );
        assert!(!path_component_ok("name "));
        assert!(path_component_ok("name"));
    }

    #[test]
    fn rom_alias_is_not_a_host_directory() {
        let mounts = [mount("rom", MountKind::Rom, "")];
        assert_eq!(rom_prefix(&mounts, "rom:/a/b"), Some("rom"));
        assert_eq!(rom_prefix(&mounts, "rom:a"), Some("rom"));
        assert_eq!(rom_prefix(&mounts, "other:/a"), None);
        assert_eq!(
            resolve_host_path(&mounts, "rom:/a/b"),
            Err(FsResult::UNSUPPORTED_OPEN)
        );
    }

    #[test]
    fn profile_and_mounts_do_not_touch_disk() {
        let path = Path::new("/this/fs-scaffold-profile/must/not/be/created");
        let mut host = HostFs::default();
        host.set_profile(path).unwrap();
        assert_eq!(host.profile(), Some(path));
        assert!(!host.storage_ready());
        assert!(!path.exists());
        assert_eq!(
            host.mount_save("", AccountUid { low: 0, high: 0 }),
            Err(CallError::Guest(FsResult::INVALID_ARGUMENT))
        );
        assert_eq!(host.mount_rom("rom"), Err(CallError::Unimplemented));
        assert!(host.mounts().is_empty());
        assert_eq!(
            host.open_file("save:/a", OpenMode::READ),
            Err(CallError::Guest(FsResult::PATH_NOT_FOUND))
        );
        host.push_mount(mount(
            "save",
            MountKind::SaveReadOnly,
            "/this/fs-scaffold-save/must/not/be/created",
        ));
        let write = OpenMode::from_bits(OpenMode::WRITE.bits()).unwrap();
        assert_eq!(
            host.open_file("save:/a", write),
            Err(CallError::Guest(FsResult::UNSUPPORTED_OPEN))
        );
        assert_eq!(
            host.open_file("save:/a", OpenMode::READ),
            Err(CallError::Unimplemented)
        );
        assert!(!Path::new("/this/fs-scaffold-save/must/not/be/created/a").exists());
        assert_eq!(FILE_CAP, 1024);
        assert_eq!(DIRECTORY_CAP, 256);
        assert_eq!(PATH_CAP, 1100);
        assert_eq!(CACHE_LIST_CAP, 64);
        assert_eq!(MOUNT_CAP, 16);
    }
}
