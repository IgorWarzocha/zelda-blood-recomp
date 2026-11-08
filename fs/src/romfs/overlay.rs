//! Overlay rows after they have been checked, plus index lookup.

use super::error::LoadError;
use super::manifest::Draft;

/// Identity recorded for an overlay file at load. `pad` keeps the record 40 bytes.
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
    pub index: u64,
    pub size: u64,
    pub romfs_path: String,
    pub host_path: String,
    pub identity: FileIdentity,
    pub digest: [u8; 32],
    pub added: bool,
}

pub(crate) fn slot(overlays: &[Overlay], index: u64) -> Option<usize> {
    let mut lo = 0;
    let mut hi = overlays.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if overlays[mid].index < index {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    (lo < overlays.len() && overlays[lo].index == index).then_some(lo)
}

pub(crate) fn find_added(added: &[String], name: &str) -> Option<usize> {
    let index = lower_added(added, name);
    (index < added.len() && added[index] == name).then_some(index)
}

pub(crate) fn lower_added(added: &[String], name: &str) -> usize {
    let mut lo = 0;
    let mut hi = added.len();
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if added[mid].as_str() < name {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

pub(crate) fn finish(
    mut drafts: Vec<Draft>,
    file_count: u64,
) -> Result<(Vec<Overlay>, Vec<String>), LoadError> {
    let mut added: Vec<usize> = drafts
        .iter()
        .enumerate()
        .filter(|(_, draft)| draft.added)
        .map(|(index, _)| index)
        .collect();
    added.sort_by(|&left, &right| drafts[left].romfs_path.cmp(&drafts[right].romfs_path));
    for pair in added.windows(2) {
        if drafts[pair[0]].romfs_path == drafts[pair[1]].romfs_path {
            return Err(LoadError::OverlayDuplicate);
        }
    }
    for (order, draft_index) in added.iter().copied().enumerate() {
        drafts[draft_index].index = file_count + order as u64;
    }
    drafts.sort_by(|left, right| left.index.cmp(&right.index));
    for pair in drafts.windows(2) {
        if pair[0].index == pair[1].index {
            return Err(LoadError::OverlayDuplicate);
        }
    }
    let overlays: Vec<Overlay> = drafts.into_iter().map(Into::into).collect();
    let added_paths = overlays
        .iter()
        .filter(|overlay| overlay.added)
        .map(|overlay| overlay.romfs_path.clone())
        .collect();
    Ok((overlays, added_paths))
}

impl From<Draft> for Overlay {
    fn from(draft: Draft) -> Self {
        Self {
            index: draft.index,
            size: draft.size,
            romfs_path: draft.romfs_path,
            host_path: draft.host_path,
            identity: draft.identity,
            digest: draft.digest,
            added: draft.added,
        }
    }
}
