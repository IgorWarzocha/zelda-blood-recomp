//! ExeFS NSO intake, segment placement, zero-filled bss, and bounds-checked LE helpers.

use std::path::Path;

use crate::{LayoutEntry, LoadError, ModuleName, PAGE};

pub(crate) struct NsoImage {
    pub bytes: Vec<u8>,
    pub text_end: u64,
    pub data_off: u64,
}

struct Segment {
    file_off: u64,
    mem_off: u64,
    size: u64,
    file_len: u64,
    compressed: bool,
}

const SLACK: u64 = 1 << 20;

pub(crate) fn read_u32(buf: &[u8], off: u64) -> Option<u32> {
    Some(u32::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn read_u64(buf: &[u8], off: u64) -> Option<u64> {
    Some(u64::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn read_i32(buf: &[u8], off: u64) -> Option<i32> {
    Some(i32::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn read_i64(buf: &[u8], off: u64) -> Option<i64> {
    Some(i64::from_le_bytes(read_array(buf, off)?))
}

pub(crate) fn write_u64(buf: &mut [u8], off: u64, value: u64) -> bool {
    let Some(start) = usize::try_from(off).ok() else {
        return false;
    };
    let Some(end) = start.checked_add(8) else {
        return false;
    };
    let Some(slot) = buf.get_mut(start..end) else {
        return false;
    };
    slot.copy_from_slice(&value.to_le_bytes());
    true
}

pub(crate) fn cstr(buf: &[u8], off: u64) -> Option<Vec<u8>> {
    let start = usize::try_from(off).ok()?;
    let rest = buf.get(start..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    Some(rest[..end].to_vec())
}

fn read_array<const N: usize>(buf: &[u8], off: u64) -> Option<[u8; N]> {
    let start = usize::try_from(off).ok()?;
    let end = start.checked_add(N)?;
    let bytes = buf.get(start..end)?;
    let mut out = [0; N];
    out.copy_from_slice(bytes);
    Some(out)
}

/// Read one ExeFS file, capped so a huge path cannot be read into memory.
pub(crate) fn exefs(dir: &Path, entry: &LayoutEntry) -> Result<Vec<u8>, LoadError> {
    let path = dir.join(entry.name.as_str());
    let name = entry.name;
    let meta = std::fs::metadata(&path).map_err(|err| read_err(name, &path, &err))?;
    if !meta.is_file() {
        return Err(LoadError::Read {
            name,
            path,
            detail: "not a file".to_string(),
        });
    }
    let len = meta.len();
    if len < 0x100 {
        return Err(LoadError::Truncated { name });
    }
    let limit = entry.size.saturating_mul(2).saturating_add(SLACK);
    if len > limit {
        return Err(LoadError::TooLarge { name, len });
    }
    std::fs::read(&path).map_err(|err| read_err(name, &path, &err))
}

fn read_err(name: ModuleName, path: &Path, err: &std::io::Error) -> LoadError {
    LoadError::Read {
        name,
        path: path.to_path_buf(),
        detail: err.to_string(),
    }
}

pub(crate) fn decode(
    raw: &[u8],
    name: ModuleName,
    layout_size: u64,
) -> Result<NsoImage, LoadError> {
    if raw.len() < 0x100 {
        return Err(LoadError::Truncated { name });
    }
    if raw.get(..4) != Some(b"NSO0".as_slice()) {
        return Err(LoadError::NotNso { name });
    }
    let flags = read_u32(raw, 0x0c).ok_or(LoadError::Truncated { name })?;
    let bss = u64::from(read_u32(raw, 0x3c).ok_or(LoadError::Truncated { name })?);
    let mut segs = Vec::with_capacity(3);
    for index in 0..3 {
        segs.push(segment(raw, flags, index, name)?);
    }
    let data = &segs[2];
    let Some(end) = data
        .mem_off
        .checked_add(data.size)
        .and_then(|sum| sum.checked_add(bss))
    else {
        return Err(LoadError::ImageEnd { name });
    };
    let Some(image_size) = end.checked_add(PAGE - 1).map(|sum| sum & !(PAGE - 1)) else {
        return Err(LoadError::ImageEnd { name });
    };
    if image_size != layout_size {
        return Err(LoadError::ImageSize {
            name,
            image: image_size,
            layout: layout_size,
        });
    }
    if data.mem_off & (PAGE - 1) != 0 {
        return Err(LoadError::DataAlign { name });
    }
    let text_end = segs[0]
        .mem_off
        .checked_add(segs[0].size)
        .ok_or(LoadError::SegmentImage { name, segment: 0 })?;
    let ro_end = segs[1]
        .mem_off
        .checked_add(segs[1].size)
        .ok_or(LoadError::SegmentImage { name, segment: 1 })?;
    if segs[1].mem_off < text_end || ro_end > data.mem_off {
        return Err(LoadError::SegmentOrder { name });
    }
    let len = usize::try_from(image_size).map_err(|_| LoadError::ImageEnd { name })?;
    let mut bytes = vec![0u8; len];
    for (index, seg) in segs.iter().enumerate() {
        place(raw, seg, index as u8, name, &mut bytes)?;
    }
    Ok(NsoImage {
        bytes,
        text_end,
        data_off: data.mem_off,
    })
}

fn segment(raw: &[u8], flags: u32, index: usize, name: ModuleName) -> Result<Segment, LoadError> {
    let header = 0x10 + index as u64 * 0x10;
    let file_off = u64::from(read_u32(raw, header).ok_or(LoadError::Truncated { name })?);
    let mem_off = u64::from(read_u32(raw, header + 4).ok_or(LoadError::Truncated { name })?);
    let size = u64::from(read_u32(raw, header + 8).ok_or(LoadError::Truncated { name })?);
    let csize =
        u64::from(read_u32(raw, 0x60 + index as u64 * 4).ok_or(LoadError::Truncated { name })?);
    let compressed = (flags >> index) & 1 == 1;
    let file_len = if compressed { csize } else { size };
    let Some(file_end) = file_off.checked_add(file_len) else {
        return Err(LoadError::SegmentFile {
            name,
            segment: index as u8,
        });
    };
    if file_end > raw.len() as u64 {
        return Err(LoadError::SegmentFile {
            name,
            segment: index as u8,
        });
    }
    Ok(Segment {
        file_off,
        mem_off,
        size,
        file_len,
        compressed,
    })
}

fn place(
    raw: &[u8],
    seg: &Segment,
    index: u8,
    name: ModuleName,
    image: &mut [u8],
) -> Result<(), LoadError> {
    let Some(mem_end) = seg.mem_off.checked_add(seg.size) else {
        return Err(LoadError::SegmentImage {
            name,
            segment: index,
        });
    };
    if mem_end > image.len() as u64 {
        return Err(LoadError::SegmentImage {
            name,
            segment: index,
        });
    }
    let src = raw
        .get(
            span(seg.file_off, seg.file_len).ok_or(LoadError::SegmentFile {
                name,
                segment: index,
            })?,
        )
        .ok_or(LoadError::SegmentFile {
            name,
            segment: index,
        })?;
    let into = image
        .get_mut(span(seg.mem_off, seg.size).ok_or(LoadError::SegmentImage {
            name,
            segment: index,
        })?)
        .ok_or(LoadError::SegmentImage {
            name,
            segment: index,
        })?;
    if seg.compressed {
        let decoded = if src.is_empty() {
            Ok(0)
        } else {
            lz4_flex::block::decompress_into(src, into)
        };
        if decoded.ok() != Some(into.len()) {
            return Err(LoadError::Lz4 {
                name,
                segment: index,
            });
        }
    } else if into.len() != src.len() {
        return Err(LoadError::SegmentFile {
            name,
            segment: index,
        });
    } else {
        into.copy_from_slice(src);
    }
    Ok(())
}

fn span(off: u64, len: u64) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(off).ok()?;
    let len = usize::try_from(len).ok()?;
    Some(start..start.checked_add(len)?)
}
