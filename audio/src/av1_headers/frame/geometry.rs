// SPDX-License-Identifier: GPL-3.0-or-later
// Derived from Mars7x/echora 16a34a6ecc027faafc7b653a3ab115e437d0ec5a.
// See audio/vendor/echora/NOTICE and LICENSE.
use super::*;

/// frame_size() with superres_params() and compute_image_size().
pub(super) fn frame_size(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    if h.frame_size_override_flag {
        h.size.frame_width = r.f(u32::from(seq.frame_width_bits_minus_1) + 1)? + 1;
        h.size.frame_height = r.f(u32::from(seq.frame_height_bits_minus_1) + 1)? + 1;
    } else {
        h.size.frame_width = u32::from(seq.max_frame_width_minus_1) + 1;
        h.size.frame_height = u32::from(seq.max_frame_height_minus_1) + 1;
    }
    superres_params(r, seq, &mut h.size)
}

pub(super) fn superres_params(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    s: &mut FrameSize,
) -> Result<(), Error> {
    s.use_superres = seq.enable_superres && r.flag()?;
    if s.use_superres {
        s.coded_denom = r.f(SUPERRES_DENOM_BITS)? as u8;
        s.superres_denom = u32::from(s.coded_denom) + SUPERRES_DENOM_MIN;
    } else {
        s.coded_denom = 0;
        s.superres_denom = SUPERRES_NUM;
    }
    s.upscaled_width = s.frame_width;
    s.frame_width = (s.upscaled_width * SUPERRES_NUM + s.superres_denom / 2) / s.superres_denom;
    s.mi_cols = 2 * ((s.frame_width + 7) >> 3);
    s.mi_rows = 2 * ((s.frame_height + 7) >> 3);
    Ok(())
}

pub(super) fn render_size(r: &mut BitReader<'_>, h: &mut FrameHeader) -> Result<(), Error> {
    h.size.render_and_frame_size_different = r.flag()?;
    if h.size.render_and_frame_size_different {
        h.size.render_width = r.f(16)? + 1;
        h.size.render_height = r.f(16)? + 1;
    } else {
        h.size.render_width = h.size.upscaled_width;
        h.size.render_height = h.size.frame_height;
    }
    Ok(())
}

pub(super) fn frame_size_with_refs(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    state: &RefState,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    for i in 0..REFS_PER_FRAME {
        if r.flag()? {
            let slot = &state.slots[usize::from(h.ref_frame_idx[i])];
            h.size.found_ref = true;
            h.size.frame_width = slot.upscaled_width;
            h.size.frame_height = slot.frame_height;
            h.size.render_width = slot.render_width;
            h.size.render_height = slot.render_height;
            return superres_params(r, seq, &mut h.size);
        }
    }
    frame_size(r, seq, h)?;
    render_size(r, h)
}

pub(super) fn tile_log2(blk_size: u32, target: u32) -> u32 {
    let mut k = 0;
    while (blk_size << k) < target {
        k += 1;
    }
    k
}

/// tile_info() of section 5.9.15.
pub(super) fn tile_info(
    r: &mut BitReader<'_>,
    seq: &SequenceHeader,
    h: &mut FrameHeader,
) -> Result<(), Error> {
    let (mi_cols, mi_rows) = (h.size.mi_cols, h.size.mi_rows);
    let sb_shift = if seq.use_128x128_superblock { 5 } else { 4 };
    let sb_cols = (mi_cols + (1 << sb_shift) - 1) >> sb_shift;
    let sb_rows = (mi_rows + (1 << sb_shift) - 1) >> sb_shift;
    let sb_size = sb_shift + 2;
    let max_tile_width_sb = MAX_TILE_WIDTH >> sb_size;
    let mut max_tile_area_sb = MAX_TILE_AREA >> (2 * sb_size);
    let min_log2_tile_cols = tile_log2(max_tile_width_sb, sb_cols);
    let max_log2_tile_cols = tile_log2(1, sb_cols.min(MAX_TILE_COLS));
    let max_log2_tile_rows = tile_log2(1, sb_rows.min(MAX_TILE_ROWS));
    let min_log2_tiles = min_log2_tile_cols.max(tile_log2(max_tile_area_sb, sb_rows * sb_cols));

    let t = &mut h.tile_info;
    t.uniform_tile_spacing_flag = r.flag()?;
    // Superblock starts; MiColStarts are these shifted, with MiCols last.
    let mut col_starts_sb = Vec::new();
    let mut row_starts_sb = Vec::new();
    if t.uniform_tile_spacing_flag {
        t.tile_cols_log2 = min_log2_tile_cols;
        while t.tile_cols_log2 < max_log2_tile_cols && r.flag()? {
            t.tile_cols_log2 += 1;
        }
        let tile_width_sb = (sb_cols + (1 << t.tile_cols_log2) - 1) >> t.tile_cols_log2;
        col_starts_sb.extend((0..sb_cols).step_by(tile_width_sb as usize));
        let min_log2_tile_rows = min_log2_tiles.saturating_sub(t.tile_cols_log2);
        t.tile_rows_log2 = min_log2_tile_rows;
        while t.tile_rows_log2 < max_log2_tile_rows && r.flag()? {
            t.tile_rows_log2 += 1;
        }
        let tile_height_sb = (sb_rows + (1 << t.tile_rows_log2) - 1) >> t.tile_rows_log2;
        row_starts_sb.extend((0..sb_rows).step_by(tile_height_sb as usize));
    } else {
        let mut widest_tile_sb = 0;
        let mut start_sb = 0;
        while start_sb < sb_cols {
            if col_starts_sb.len() as u32 >= MAX_TILE_COLS {
                return Err(Error::Invalid("more than 64 tile columns"));
            }
            col_starts_sb.push(start_sb);
            let max_width = (sb_cols - start_sb).min(max_tile_width_sb);
            let size_sb = r.ns(max_width)? + 1;
            widest_tile_sb = widest_tile_sb.max(size_sb);
            start_sb += size_sb;
        }
        t.tile_cols_log2 = tile_log2(1, col_starts_sb.len() as u32);
        if min_log2_tiles > 0 {
            max_tile_area_sb = (sb_rows * sb_cols) >> (min_log2_tiles + 1);
        } else {
            max_tile_area_sb = sb_rows * sb_cols;
        }
        let max_tile_height_sb = (max_tile_area_sb / widest_tile_sb).max(1);
        start_sb = 0;
        while start_sb < sb_rows {
            if row_starts_sb.len() as u32 >= MAX_TILE_ROWS {
                return Err(Error::Invalid("more than 64 tile rows"));
            }
            row_starts_sb.push(start_sb);
            let max_height = (sb_rows - start_sb).min(max_tile_height_sb);
            start_sb += r.ns(max_height)? + 1;
        }
        t.tile_rows_log2 = tile_log2(1, row_starts_sb.len() as u32);
    }
    t.tile_cols = col_starts_sb.len() as u32;
    t.tile_rows = row_starts_sb.len() as u32;
    let sizes = |starts: &[u32], total: u32| -> Vec<u32> {
        (0..starts.len())
            .map(|i| starts.get(i + 1).copied().unwrap_or(total) - starts[i] - 1)
            .collect()
    };
    t.width_in_sbs_minus_1 = sizes(&col_starts_sb, sb_cols);
    t.height_in_sbs_minus_1 = sizes(&row_starts_sb, sb_rows);
    t.mi_col_starts = col_starts_sb
        .iter()
        .map(|s| s << sb_shift)
        .chain([mi_cols])
        .collect();
    t.mi_row_starts = row_starts_sb
        .iter()
        .map(|s| s << sb_shift)
        .chain([mi_rows])
        .collect();
    if t.tile_cols_log2 > 0 || t.tile_rows_log2 > 0 {
        t.context_update_tile_id = r.f(t.tile_rows_log2 + t.tile_cols_log2)?;
        if t.context_update_tile_id >= t.tile_cols * t.tile_rows {
            return Err(Error::Invalid("context_update_tile_id out of range"));
        }
        t.tile_size_bytes_minus_1 = r.f(2)? as u8;
    } else {
        t.context_update_tile_id = 0;
    }
    Ok(())
}
