//! Immediate children of one RomFS directory, taken from the sorted index.

use std::cmp::Ordering;

use crate::{CallError, DirectoryEntry, DirectoryMode, EntryKind, HostFault};

use super::overlay::{self, lower_added};
use super::path::{alias_len, relative_ok};
use super::{guest_file_size, RomFs};

/// `directory_prefix` in `romfs.c` writes into a 4096-byte buffer.
const DIRECTORY_PREFIX_CAP: usize = 4096;

impl RomFs {
    pub(crate) fn directory_prefix(&self, path: &str) -> Option<String> {
        let len = alias_len(&self.aliases, path)?;
        let bytes = path.as_bytes();
        if bytes.get(len) != Some(&b':') || bytes.get(len + 1) != Some(&b'/') {
            return None;
        }
        let mut rest = &path[len + 2..];
        while let Some(stripped) = rest.strip_prefix('/') {
            rest = stripped;
        }
        if !rest.is_empty() && !relative_ok(rest) {
            return None;
        }
        // The extra two bytes are the slash `directory_prefix` may append and the NUL.
        if rest.len().saturating_add(2) > DIRECTORY_PREFIX_CAP {
            return None;
        }
        let mut prefix = rest.to_owned();
        if !prefix.is_empty() && !prefix.ends_with('/') {
            prefix.push('/');
        }
        if prefix.is_empty() || self.folder_exists(&prefix) {
            Some(prefix)
        } else {
            None
        }
    }

    pub(crate) fn snapshot(
        &self,
        prefix: &str,
        mode: DirectoryMode,
    ) -> Result<Vec<DirectoryEntry>, CallError> {
        let mut entries = Vec::new();
        self.collect(prefix, mode, false, &mut entries)?;
        self.collect(prefix, mode, true, &mut entries)?;
        entries.sort_by(entry_order);
        entries.dedup_by(|left, right| entry_order(left, right) == Ordering::Equal);
        Ok(entries)
    }

    fn folder_exists(&self, prefix: &str) -> bool {
        let Some(index) = self.index.as_ref() else {
            return false;
        };
        let prefix_bytes = prefix.as_bytes();
        let at = index.lower(prefix_bytes);
        if at < index.file_count() && index.name(at).starts_with(prefix_bytes) {
            return true;
        }
        let added = lower_added(&self.added, prefix);
        added < self.added.len() && self.added[added].starts_with(prefix)
    }

    fn collect(
        &self,
        prefix: &str,
        mode: DirectoryMode,
        added_stream: bool,
        out: &mut Vec<DirectoryEntry>,
    ) -> Result<(), CallError> {
        let index = self
            .index
            .as_ref()
            .ok_or(CallError::Host(HostFault::Romfs))?;
        let end = if added_stream {
            self.added.len()
        } else {
            index.file_count() as usize
        };
        let prefix_bytes = prefix.as_bytes();
        let start = if added_stream {
            lower_added(&self.added, prefix)
        } else {
            index.lower(prefix_bytes) as usize
        };
        let mut previous: Option<Vec<u8>> = None;
        for cursor in start..end {
            let path: &[u8] = if added_stream {
                self.added[cursor].as_bytes()
            } else {
                index.name(cursor as u64)
            };
            if !path.starts_with(prefix_bytes) {
                break;
            }
            let name = &path[prefix_bytes.len()..];
            if let Some(slash) = name.iter().position(|byte| *byte == b'/') {
                if !mode.lists_directories() {
                    continue;
                }
                let child = &name[..slash];
                if previous.as_deref() == Some(child) {
                    continue;
                }
                push(out, child, EntryKind::Directory, 0)?;
                previous = Some(child.to_vec());
            } else if mode.lists_files() {
                let file_index = if added_stream {
                    index.file_count() + cursor as u64
                } else {
                    cursor as u64
                };
                let size = if mode.omits_file_size() {
                    0
                } else {
                    file_size(self, file_index)
                };
                push(out, name, EntryKind::File, size)?;
            }
        }
        Ok(())
    }
}

fn file_size(rom: &RomFs, file_index: u64) -> i64 {
    let size = if let Some(slot) = overlay::slot(&rom.overlays, file_index) {
        rom.overlays[slot].size
    } else {
        rom.index
            .as_ref()
            .filter(|index| file_index < index.file_count())
            .map(|index| index.row(file_index).size)
            .unwrap_or(0)
    };
    guest_file_size(size)
}

fn push(
    out: &mut Vec<DirectoryEntry>,
    name: &[u8],
    kind: EntryKind,
    size: i64,
) -> Result<(), CallError> {
    let mut entry = DirectoryEntry::new(kind, size);
    if !entry.set_name(name) {
        return Err(CallError::Host(HostFault::Romfs));
    }
    out.push(entry);
    Ok(())
}

fn entry_order(left: &DirectoryEntry, right: &DirectoryEntry) -> Ordering {
    (left.kind as i8)
        .cmp(&(right.kind as i8))
        .then_with(|| left.name_bytes().cmp(right.name_bytes()))
}
