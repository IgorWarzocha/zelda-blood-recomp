//! Path kind, directory listings, and file identity.

use std::fs::File;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum NodeKind {
    Missing,
    File,
    Dir,
    Link,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DirItem {
    pub name: String,
    pub kind: NodeKind,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct DiskId {
    pub volume: u32,
    pub file_id: u64,
    pub size: u64,
    pub write_time: u64,
    pub create_time: u64,
}

pub(crate) fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos() as u64)
        .unwrap_or(0)
}

pub(crate) fn kind(path: &Path) -> std::io::Result<NodeKind> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(kind_of(&meta)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(NodeKind::Missing),
        Err(err) => Err(err),
    }
}

pub(crate) fn list_dir(path: &Path) -> std::io::Result<Vec<DirItem>> {
    let mut items = Vec::new();
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "file name is not utf-8",
            ));
        };
        let file_type = entry.file_type()?;
        let (kind, size) = if file_type.is_symlink() {
            let meta = std::fs::symlink_metadata(entry.path())?;
            (NodeKind::Link, meta.len())
        } else if file_type.is_dir() {
            (NodeKind::Dir, 0)
        } else {
            let meta = entry.metadata()?;
            (NodeKind::File, meta.len())
        };
        items.push(DirItem {
            name: name.to_owned(),
            kind,
            size,
        });
    }
    Ok(items)
}

pub(crate) fn list_or_empty(path: &Path) -> std::io::Result<Vec<DirItem>> {
    match kind(path)? {
        NodeKind::Missing => Ok(Vec::new()),
        NodeKind::Dir => list_dir(path),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "not a directory",
        )),
    }
}

pub(crate) fn ensure_dir_all(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

pub(crate) fn identity(file: &File) -> std::io::Result<DiskId> {
    let meta = file.metadata()?;
    Ok(DiskId {
        volume: meta.dev() as u32,
        file_id: meta.ino(),
        size: meta.len(),
        write_time: stamp(meta.mtime(), meta.mtime_nsec()),
        create_time: stamp(meta.ctime(), meta.ctime_nsec()),
    })
}

fn kind_of(meta: &std::fs::Metadata) -> NodeKind {
    let file_type = meta.file_type();
    if file_type.is_symlink() {
        NodeKind::Link
    } else if file_type.is_dir() {
        NodeKind::Dir
    } else {
        NodeKind::File
    }
}

fn stamp(seconds: i64, nanos: i64) -> u64 {
    if seconds < 0 {
        return 0;
    }
    (seconds as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(if nanos < 0 { 0 } else { nanos as u64 })
}
