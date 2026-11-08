//! Mount names and host path checks. Nothing here touches the filesystem.

use std::path::{Path, PathBuf};

use crate::FsResult;

use super::PATH_CAP;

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

pub(crate) fn mount_label(path: &str) -> Result<&str, FsResult> {
    let colon = path.find(':').ok_or(FsResult::INVALID_PATH)?;
    if colon == 0 {
        return Err(FsResult::INVALID_PATH);
    }
    Ok(&path[..colon])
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
    // Count the guest suffix before its trailing slash is dropped. `root + "/"`
    // at the cap is invalid even though the stored path is `root`.
    if root.as_os_str().len().saturating_add(rest.len()) >= PATH_CAP {
        return Err(FsResult::INVALID_PATH);
    }
    Ok(out)
}
