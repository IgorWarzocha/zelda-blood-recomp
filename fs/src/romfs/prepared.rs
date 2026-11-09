//! A prepared RomFS directory: `index.json` plus `romfs.bin`.
//!
//! `romfs.bin` may be a link. Its length is checked and its bytes are not read.

use std::path::Path;

use crate::sha256::Sha256;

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
            digest: Sha256::hash(&bytes),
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
        .sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let mut names = 0usize;
    for index in 0..listed.files.len() {
        let (path, offset, size) = &listed.files[index];
        let name = path.as_bytes();
        if name.is_empty() || name[0] == b'/' || name.contains(&b'\\') || name.contains(&0) {
            return Err(LoadError::PreparedManifest);
        }
        if index > 0 && listed.files[index - 1].0.as_bytes() >= name {
            return Err(LoadError::PreparedManifest);
        }
        let end = offset
            .checked_add(*size)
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
    Ok(index::encode(&listed.files))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::RomFs;
    use crate::romfs::LoadError;
    use crate::test_tmp::Scratch;

    fn write_dir(dir: &std::path::Path, image: &[u8], index: &str) {
        std::fs::write(dir.join("romfs.bin"), image).unwrap();
        std::fs::write(dir.join("index.json"), index).unwrap();
    }

    #[test]
    fn a_prepared_directory_orders_files_and_follows_the_image_link() {
        let scratch = Scratch::new();
        let image = scratch.path().join("image.bin");
        std::fs::write(&image, b"abcd").unwrap();
        let dir = scratch.path().join("romfs");
        std::fs::create_dir(&dir).unwrap();
        symlink(&image, dir.join("romfs.bin")).unwrap();
        std::fs::write(
            dir.join("index.json"),
            r#"{"status":"pass","romfs_sha256":"ignored","romfs_size":4,"files":[{"path":"b.txt","offset":2,"size":2},{"path":"a\u002Etxt","offset":0,"size":2}]}"#,
        )
        .unwrap();
        let rom = RomFs::open_prepared(&dir).unwrap();
        assert_eq!(rom.file_count(), 2);
        assert_eq!(rom.entry(0).unwrap().0, b"a.txt");
        assert_eq!(rom.entry(1).unwrap().1, 2);
    }

    #[test]
    fn a_manifest_that_did_not_pass_is_refused() {
        let scratch = Scratch::new();
        write_dir(
            scratch.path(),
            b"ab",
            r#"{"status":"fail","romfs_size":2,"files":[{"path":"a.txt","offset":0,"size":2}]}"#,
        );
        assert_eq!(
            RomFs::open_prepared(scratch.path()).err(),
            Some(LoadError::PreparedManifest)
        );
    }

    #[test]
    fn an_image_of_the_wrong_length_is_refused() {
        let scratch = Scratch::new();
        write_dir(
            scratch.path(),
            b"ab",
            r#"{"status":"pass","romfs_size":4,"files":[{"path":"a.txt","offset":0,"size":2}]}"#,
        );
        assert_eq!(
            RomFs::open_prepared(scratch.path()).err(),
            Some(LoadError::ImageSize)
        );
    }
}
