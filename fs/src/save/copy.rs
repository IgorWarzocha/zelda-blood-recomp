//! Copy a save tree. Unchanged files become hard links to the newest save.

use std::path::Path;

use crate::disk::{self, NodeKind};
use crate::CallError;

use super::{journal, SaveTransaction};

#[derive(Default)]
pub(crate) struct CopyStats {
    pub files: u32,
    pub linked: u32,
    pub bytes: u64,
}

impl SaveTransaction {
    pub fn create_working_copy(&mut self) -> Result<(), CallError> {
        let source = self.newest().to_path_buf();
        let work = self.layout.working_copy.clone();
        disk::remove_tree(&work).map_err(journal)?;
        let mut stats = CopyStats::default();
        if let Err(err) = copy_tree(&source, &work, None, false, &mut stats) {
            let _ = disk::remove_tree(&work);
            return Err(journal(err));
        }
        Ok(())
    }

    pub fn discard_working_copy(&mut self) -> Result<(), CallError> {
        self.activity.dirty = false;
        disk::remove_tree(&self.layout.working_copy).map_err(journal)
    }
}

pub(crate) fn copy_tree(
    src: &Path,
    dst: &Path,
    base: Option<&Path>,
    durable: bool,
    stats: &mut CopyStats,
) -> std::io::Result<()> {
    std::fs::create_dir(dst)?;
    for item in disk::list_dir(src)? {
        if item.kind == NodeKind::Link {
            continue;
        }
        let from = src.join(&item.name);
        let to = dst.join(&item.name);
        let base_child = existing_child(base, &item.name);
        if item.kind == NodeKind::Dir {
            copy_tree(&from, &to, base_child.as_deref(), durable, stats)?;
            continue;
        }
        let linked = base_child.as_ref().is_some_and(|base_file| {
            disk::same_bytes(&from, base_file) && std::fs::hard_link(base_file, &to).is_ok()
        });
        if linked {
            stats.linked = stats.linked.saturating_add(1);
        } else {
            stats.bytes = stats
                .bytes
                .saturating_add(disk::copy_file(&from, &to, durable)?);
        }
        stats.files = stats.files.saturating_add(1);
    }
    if durable {
        let _ = sync_dir(dst);
    }
    Ok(())
}

pub(crate) fn same_tree(left: &Path, right: &Path) -> std::io::Result<bool> {
    let mut left_items = disk::list_dir(left)?;
    let mut right_items = disk::list_dir(right)?;
    left_items.sort_by(|a, b| a.name.cmp(&b.name));
    right_items.sort_by(|a, b| a.name.cmp(&b.name));
    if left_items.len() != right_items.len() {
        return Ok(false);
    }
    for (a, b) in left_items.iter().zip(&right_items) {
        if a.name != b.name || a.kind != b.kind || a.kind == NodeKind::Link {
            return Ok(false);
        }
        let left_path = left.join(&a.name);
        let right_path = right.join(&b.name);
        let same = if a.kind == NodeKind::Dir {
            same_tree(&left_path, &right_path)?
        } else {
            disk::same_inode(&left_path, &right_path)
        };
        if !same {
            return Ok(false);
        }
    }
    Ok(true)
}

fn existing_child(base: Option<&Path>, name: &str) -> Option<std::path::PathBuf> {
    let path = base?.join(name);
    match disk::kind(&path) {
        Ok(NodeKind::Missing) | Err(_) => None,
        Ok(_) => Some(path),
    }
}

fn sync_dir(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}
