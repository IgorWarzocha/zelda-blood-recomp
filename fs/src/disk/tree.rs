//! Directory trees and durable renames.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::thread;
use std::time::Duration;

use super::meta::{NodeKind, kind, list_dir};

/// Busy rename. Linux `EBUSY` is retried. Other errors return at once.
pub(crate) fn move_dir(from: &Path, to: &Path, tries: u32) -> io::Result<()> {
    let tries = tries.max(1);
    for attempt in 0..tries {
        match std::fs::rename(from, to) {
            Ok(()) => {
                let _ = sync_parent(from);
                let _ = sync_parent(to);
                return Ok(());
            }
            Err(err) if err.raw_os_error() == Some(16) && attempt + 1 < tries => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(ErrorKind::Other, "rename stayed busy"))
}

pub(crate) fn rename_path(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// Removes a tree. A symbolic link is unlinked and not followed. Missing is success.
/// After a child fails, still attempt its siblings and return the first error.
pub(crate) fn remove_tree(path: &Path) -> io::Result<()> {
    match kind(path)? {
        NodeKind::Missing => Ok(()),
        NodeKind::File | NodeKind::Link => std::fs::remove_file(path),
        NodeKind::Dir => remove_dir(path),
    }
}

fn remove_dir(path: &Path) -> io::Result<()> {
    let mut first = None;
    match list_dir(path) {
        Ok(items) => {
            for item in items {
                if let Err(err) = remove_tree(&path.join(&item.name)) {
                    first.get_or_insert(err);
                }
            }
        }
        Err(err) => {
            first.get_or_insert(err);
        }
    }
    if let Err(err) = std::fs::remove_dir(path) {
        first.get_or_insert(err);
    }
    match first {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn sync_parent(path: &Path) -> io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    File::open(parent)?.sync_all()
}
