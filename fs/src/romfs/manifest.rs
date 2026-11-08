//! One overlay directory's `manifest.tsv`.

use std::fs::File;
use std::path::Path;

use crate::disk::{self, DiskId};
use super::error::LoadError;
use super::index::ImageIndex;
use super::overlay::FileIdentity;
use super::path::relative_ok;

pub(crate) struct Draft {
    pub index: u64,
    pub size: u64,
    pub romfs_path: String,
    pub host_path: String,
    pub identity: FileIdentity,
    pub digest: [u8; 32],
    pub added: bool,
}

pub(crate) fn apply(
    dir: &Path,
    optional: bool,
    index: &ImageIndex,
    image: &File,
    out: &mut Vec<Draft>,
) -> Result<bool, LoadError> {
    match read_manifest(dir) {
        Ok(None) => Ok(true),
        Ok(Some(text)) => match parse(&text, dir, index, image) {
            Ok(files) => {
                out.extend(files);
                Ok(true)
            }
            Err(_) if optional => Ok(false),
            Err(err) => Err(err),
        },
        Err(_) if optional => Ok(false),
        Err(err) => Err(err),
    }
}

fn read_manifest(dir: &Path) -> Result<Option<String>, LoadError> {
    let path = dir.join("manifest.tsv");
    match std::fs::read(&path) {
        Ok(bytes) if bytes.len() > (16 << 20) => Err(LoadError::Manifest),
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| LoadError::Manifest),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(LoadError::Manifest),
    }
}

fn parse(
    text: &str,
    dir: &Path,
    index: &ImageIndex,
    image: &File,
) -> Result<Vec<Draft>, LoadError> {
    let mut drafts = Vec::new();
    for line in text.split_inclusive('\n') {
        let line = line.trim_end_matches(['\n', '\r']);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        drafts.push(one_line(line, dir, index, image)?);
    }
    Ok(drafts)
}

fn one_line(line: &str, dir: &Path, index: &ImageIndex, image: &File) -> Result<Draft, LoadError> {
    let mut parts = line.split('\t');
    let name = parts.next().ok_or(LoadError::Manifest)?;
    let size_text = parts.next().ok_or(LoadError::Manifest)?;
    let sha_text = parts.next().ok_or(LoadError::Manifest)?;
    let orig_text = parts.next().ok_or(LoadError::Manifest)?;
    if parts.next().is_some() || name.len() > 4095 || !relative_ok(name) {
        return Err(LoadError::OverlayPath);
    }
    let size = parse_size(size_text)?;
    let digest = parse_hex(sha_text).ok_or(LoadError::Manifest)?;
    let added = orig_text == "-";
    let original = if added {
        None
    } else {
        Some(parse_hex(orig_text).ok_or(LoadError::Manifest)?)
    };
    let found = index.find(name);
    if added && found.is_some() {
        return Err(LoadError::OverlayAdded);
    }
    if !added && found.is_none() {
        return Err(LoadError::OverlayMissing);
    }
    if let (Some(row_index), Some(original)) = (found, original) {
        let row = index.row(row_index);
        let got =
            disk::hash_file(image, row.offset, row.size).map_err(|_| LoadError::OverlayOriginal)?;
        if got != original {
            return Err(LoadError::OverlayOriginal);
        }
    }
    let host = dir.join(name);
    let file = File::open(&host).map_err(|_| LoadError::OverlayMissing)?;
    let id = disk::identity(&file).map_err(|_| LoadError::OverlaySize)?;
    if id.size != size {
        return Err(LoadError::OverlaySize);
    }
    let got = disk::hash_file(&file, 0, size).map_err(|_| LoadError::OverlayDigest)?;
    if got != digest {
        return Err(LoadError::OverlayDigest);
    }
    Ok(Draft {
        index: found.unwrap_or(u64::MAX),
        size,
        romfs_path: name.to_owned(),
        host_path: host.to_str().ok_or(LoadError::OverlayPath)?.to_owned(),
        identity: to_identity(id),
        digest,
        added,
    })
}

fn parse_size(text: &str) -> Result<u64, LoadError> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(LoadError::Manifest);
    }
    text.parse().map_err(|_| LoadError::Manifest)
}

fn parse_hex(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for index in 0..32 {
        out[index] = hex_byte(bytes[index * 2], bytes[index * 2 + 1])?;
    }
    Some(out)
}

/// `sscanf` reads overlay digests with `%[0-9a-f]`, so uppercase is not a hash.
fn hex_byte(hi: u8, lo: u8) -> Option<u8> {
    Some(nibble(hi)? << 4 | nibble(lo)?)
}

fn nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

pub(crate) fn to_identity(id: DiskId) -> FileIdentity {
    FileIdentity {
        volume: id.volume,
        pad: 0,
        file_id: id.file_id,
        size: id.size,
        write_time: id.write_time,
        create_time: id.create_time,
    }
}

pub(crate) fn same_identity(disk_id: &DiskId, identity: &FileIdentity) -> bool {
    disk_id.volume == identity.volume
        && disk_id.file_id == identity.file_id
        && disk_id.size == identity.size
        && disk_id.write_time == identity.write_time
        && disk_id.create_time == identity.create_time
}
