//! A prepared RomFS directory: `index.json` plus `romfs.bin`.
//!
//! `romfs.bin` may be a link. Its length is checked and its bytes are not read.

use std::path::Path;

use sha2::{Digest, Sha256};

use super::RomFs;
use super::error::LoadError;
use super::index;
use super::manifest_json::{self, Listed};
use super::options::{IndexExpectation, LoadOptions};

impl RomFs {
    /// Open `dir/index.json` and `dir/romfs.bin`.
    ///
    /// The manifest's `status` must be `pass`. File rows are ordered by path
    /// bytes and checked against `romfs_size` before the image is opened.
    pub fn open_prepared(dir: &Path) -> Result<Self, LoadError> {
        let listed = manifest_json::read_manifest(&dir.join("index.json"))?;
        let image = dir.join("romfs.bin");
        let file_count = listed.files.len() as u64;
        let image_size = listed.image_size;
        let bytes = index_bytes(listed)?;
        let expected = IndexExpectation {
            digest: Sha256::digest(&bytes).into(),
            file_count,
            image_size,
            image_digest: None,
        };
        Self::load(&LoadOptions::image_only(&bytes, &image, &expected))
    }
}

fn index_bytes(mut listed: Listed) -> Result<Vec<u8>, LoadError> {
    listed
        .files
        .sort_by(|left, right| left.path.as_bytes().cmp(right.path.as_bytes()));
    let mut names = 0usize;
    for index in 0..listed.files.len() {
        let row = &listed.files[index];
        let name = row.path.as_bytes();
        if name.is_empty() || name[0] == b'/' || name.contains(&b'\\') || name.contains(&0) {
            return Err(LoadError::PreparedManifest);
        }
        if index > 0 && listed.files[index - 1].path.as_bytes() >= name {
            return Err(LoadError::PreparedManifest);
        }
        let end = row
            .offset
            .checked_add(row.size)
            .ok_or(LoadError::PreparedManifest)?;
        if end > listed.image_size {
            return Err(LoadError::PreparedManifest);
        }
        names = names
            .checked_add(name.len())
            .and_then(|sum| sum.checked_add(1))
            .ok_or(LoadError::PreparedManifest)?;
    }
    if listed.files.is_empty() || names > u32::MAX as usize {
        return Err(LoadError::PreparedManifest);
    }
    Ok(index::encode(
        listed
            .files
            .iter()
            .map(|row| (row.path.as_bytes(), row.offset, row.size)),
    ))
}
