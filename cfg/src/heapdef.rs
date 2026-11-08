//! Zstd HeapDef rewrite (`res_heapdef_build`).
//!
//! A dictionary frame, an unsized frame, and a table without the two heap sizes
//! are left alone. The replacement is compressed at level 9.

use crate::byml;
use crate::error::{Error, HeapDefError, Result};

pub(crate) fn rebuild(table: &[u8], extra: u64) -> Result<Vec<u8>> {
    if extra == 0 {
        return Err(Error::HeapDef(HeapDefError::Unchanged));
    }
    if zstd::zstd_safe::get_dict_id_from_frame(table).is_some() {
        return Err(Error::HeapDef(HeapDefError::Dictionary));
    }
    let raw_n = match zstd::zstd_safe::get_frame_content_size(table) {
        Ok(Some(n)) if n <= (64u64 << 20) => n as usize,
        _ => return Err(Error::HeapDef(HeapDefError::Frame)),
    };
    let mut raw =
        zstd::bulk::decompress(table, raw_n).map_err(|_| Error::HeapDef(HeapDefError::Frame))?;
    if raw.len() != raw_n || !byml::add_heap_sizes(&mut raw, extra as i32) {
        return Err(Error::HeapDef(HeapDefError::Layout));
    }
    zstd::bulk::compress(&raw, 9).map_err(|_| Error::HeapDef(HeapDefError::Compress))
}
