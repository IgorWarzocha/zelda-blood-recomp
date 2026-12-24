//! ExeFS NSO intake via `blood/rt_module` (pure Blood LZ4 block decoder,
//! NSO0 header validation, segment placement, and BSS zeroing).

use std::path::Path;

use blood_ffi::rt_module as zb;

use crate::{LayoutEntry, LoadError, ModuleName};

pub(crate) struct NsoImage {
    pub bytes: Vec<u8>,
    pub text_end: u64,
    pub data_off: u64,
}

const SLACK: u64 = 1 << 20;

pub(crate) fn read_u32(buf: &[u8], off: u64) -> Option<u32> {
    let start = usize::try_from(off).ok()?;
    let end = start.checked_add(4)?;
    let bytes = buf.get(start..end)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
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

fn map_nso_err(code: i64, info: zb::NsoInfo, name: ModuleName, layout_size: u64) -> LoadError {
    match code {
        zb::NSO_ERR_TRUNCATED => LoadError::Truncated { name },
        zb::NSO_ERR_NOT_NSO => LoadError::NotNso { name },
        zb::NSO_ERR_IMAGE_END => LoadError::ImageEnd { name },
        zb::NSO_ERR_IMAGE_SIZE => LoadError::ImageSize {
            name,
            image: info.image_size,
            layout: layout_size,
        },
        zb::NSO_ERR_DATA_ALIGN => LoadError::DataAlign { name },
        zb::NSO_ERR_SEG_ORDER => LoadError::SegmentOrder { name },
        c if (zb::NSO_ERR_SEG_FILE_BASE - 2..=zb::NSO_ERR_SEG_FILE_BASE).contains(&c) => {
            LoadError::SegmentFile {
                name,
                segment: (zb::NSO_ERR_SEG_FILE_BASE - c) as u8,
            }
        }
        c if (zb::NSO_ERR_SEG_IMG_BASE - 2..=zb::NSO_ERR_SEG_IMG_BASE).contains(&c) => {
            LoadError::SegmentImage {
                name,
                segment: (zb::NSO_ERR_SEG_IMG_BASE - c) as u8,
            }
        }
        c if (zb::NSO_ERR_LZ4_BASE - 2..=zb::NSO_ERR_LZ4_BASE).contains(&c) => LoadError::Lz4 {
            name,
            segment: (zb::NSO_ERR_LZ4_BASE - c) as u8,
        },
        _ => LoadError::Truncated { name },
    }
}

pub(crate) fn decode(
    raw: &[u8],
    name: ModuleName,
    layout_size: u64,
) -> Result<NsoImage, LoadError> {
    let info = zb::nso_probe(raw, layout_size)
        .map_err(|(code, partial)| map_nso_err(code, partial, name, layout_size))?;
    let len = usize::try_from(info.image_size).map_err(|_| LoadError::ImageEnd { name })?;
    let mut bytes = vec![0u8; len];
    zb::nso_place(raw, &mut bytes).map_err(|code| map_nso_err(code, info, name, layout_size))?;
    Ok(NsoImage {
        bytes,
        text_end: info.text_end,
        data_off: info.data_off,
    })
}
