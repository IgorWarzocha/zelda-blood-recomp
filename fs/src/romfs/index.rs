//! `TOTKRFS1` index: sorted paths, then a string table.

use crate::sha256::Sha256;

use super::error::LoadError;
use super::options::IndexExpectation;
use super::IndexEntry;

pub(crate) struct ImageIndex {
    bytes: Vec<u8>,
    file_count: u64,
    strings_offset: u64,
}

impl std::fmt::Debug for ImageIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageIndex")
            .field("file_count", &self.file_count)
            .finish_non_exhaustive()
    }
}

impl ImageIndex {
    pub(crate) fn file_count(&self) -> u64 {
        self.file_count
    }

    pub(crate) fn row(&self, index: u64) -> IndexEntry {
        read_row(&self.bytes, index).unwrap_or(IndexEntry {
            offset: 0,
            size: 0,
            name: 0,
            len: 0,
        })
    }

    pub(crate) fn name(&self, index: u64) -> &str {
        let row = self.row(index);
        let start = self.strings_offset as usize + row.name as usize;
        let Some(end) = start
            .checked_add(row.len as usize)
            .and_then(|end| end.checked_sub(1))
        else {
            return "";
        };
        self.bytes
            .get(start..end)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
            .unwrap_or("")
    }

    pub(crate) fn lower(&self, name: &str) -> u64 {
        let mut lo = 0u64;
        let mut hi = self.file_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.name(mid) < name {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    pub(crate) fn find(&self, name: &str) -> Option<u64> {
        let index = self.lower(name);
        (index < self.file_count && self.name(index) == name).then_some(index)
    }
}

pub(crate) fn parse(bytes: &[u8], expected: &IndexExpectation) -> Result<ImageIndex, LoadError> {
    if bytes.len() < 24 || bytes.len() >= (128 << 20) {
        return Err(LoadError::IndexSize);
    }
    if Sha256::hash(bytes) != expected.digest {
        return Err(LoadError::IndexDigest);
    }
    if &bytes[..8] != b"TOTKRFS1" {
        return Err(LoadError::IndexFormat);
    }
    let file_count = read_u64(bytes, 8)?;
    let strings_offset = read_u64(bytes, 16)?;
    let strings_at = 24u64.saturating_add(file_count.saturating_mul(24));
    if file_count != expected.file_count
        || file_count >= 1_000_000
        || strings_offset != strings_at
        || strings_offset >= bytes.len() as u64
    {
        return Err(LoadError::IndexLayout);
    }
    let mut previous = None;
    for index in 0..file_count {
        let row = read_row(bytes, index).ok_or(LoadError::IndexLayout)?;
        if row.offset > expected.image_size || row.size > expected.image_size - row.offset {
            return Err(LoadError::IndexLayout);
        }
        let name = name_at(bytes, strings_offset, row)?;
        if let Some(prev) = previous {
            if prev >= name {
                return Err(LoadError::IndexLayout);
            }
        }
        previous = Some(name);
    }
    Ok(ImageIndex {
        bytes: bytes.to_vec(),
        file_count,
        strings_offset,
    })
}

pub(crate) fn encode(files: &[(&str, u64, u64)]) -> Vec<u8> {
    let mut strings = Vec::new();
    let mut rows = Vec::new();
    for (name, offset, size) in files {
        let name_off = strings.len() as u32;
        strings.extend(name.as_bytes());
        strings.push(0);
        rows.push((*offset, *size, name_off, name.len() as u32 + 1));
    }
    let count = files.len() as u64;
    let strings_offset = 24 + count * 24;
    let mut out = Vec::new();
    out.extend(b"TOTKRFS1");
    out.extend(count.to_le_bytes());
    out.extend(strings_offset.to_le_bytes());
    for (offset, size, name, len) in rows {
        out.extend(offset.to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(name.to_le_bytes());
        out.extend(len.to_le_bytes());
    }
    out.extend(strings);
    out
}

fn read_u64(bytes: &[u8], at: usize) -> Result<u64, LoadError> {
    let raw = bytes.get(at..at + 8).ok_or(LoadError::IndexLayout)?;
    let mut buf = [0u8; 8];
    buf.copy_from_slice(raw);
    Ok(u64::from_le_bytes(buf))
}

fn read_row(bytes: &[u8], index: u64) -> Option<IndexEntry> {
    let start = 24usize.checked_add((index as usize).checked_mul(24)?)?;
    let raw = bytes.get(start..start + 24)?;
    Some(IndexEntry {
        offset: u64::from_le_bytes(raw[0..8].try_into().ok()?),
        size: u64::from_le_bytes(raw[8..16].try_into().ok()?),
        name: u32::from_le_bytes(raw[16..20].try_into().ok()?),
        len: u32::from_le_bytes(raw[20..24].try_into().ok()?),
    })
}

fn name_at(bytes: &[u8], strings_offset: u64, row: IndexEntry) -> Result<&str, LoadError> {
    if row.len <= 1 {
        return Err(LoadError::IndexLayout);
    }
    let start = (strings_offset as usize)
        .checked_add(row.name as usize)
        .ok_or(LoadError::IndexLayout)?;
    let end = start
        .checked_add(row.len as usize)
        .ok_or(LoadError::IndexLayout)?;
    let raw = bytes.get(start..end).ok_or(LoadError::IndexLayout)?;
    if raw.last() != Some(&0) || raw[..raw.len() - 1].contains(&0) {
        return Err(LoadError::IndexLayout);
    }
    std::str::from_utf8(&raw[..raw.len() - 1]).map_err(|_| LoadError::IndexLayout)
}
