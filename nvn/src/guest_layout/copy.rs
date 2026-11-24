// Altered Rust port of tex_deswizzle.c, based on MacNativeGames
// nvn_deswizzle.c b75be8cf (MIT, Copyright (c) 2026 jhaizhou).
use super::storage::image_layout;
use super::{Error, Layout, LevelGeometry, TexDesc, add, blocks, linear_stride, mul};
use std::mem::MaybeUninit;

/// Offset in a Switch 2 native GOB, not the Switch 1 bit ordering.
pub fn block_linear_offset(
    x: u32,
    y: u32,
    z: u32,
    row_bytes: u32,
    rows: u32,
    tile_h: u32,
    tile_d: u32,
) -> Result<u64, Error> {
    if tile_h > 15 || tile_d > 15 {
        return Err(Error::Invalid("tile shift"));
    }
    let bh = 1u64 << tile_h;
    let bd = 1u64 << tile_d;
    let gx = u64::from(blocks(row_bytes, 64));
    let by = u64::from(rows).div_ceil(8 * bh);
    let block = 512 * bh * bd;
    let (x, y, z) = (u64::from(x), u64::from(y), u64::from(z));
    let layer = mul(mul(mul(z / bd, gx)?, by)?, block)?;
    let row = mul(mul(y / (8 * bh), gx)?, block)?;
    let col = mul(x / 64, block)?;
    let gob = ((z % bd) * bh + (y % (8 * bh)) / 8) * 512;
    // x[3:0], y[0], y[1], x[4], y[2], x[5].
    let intra = (x % 64 / 32) * 256
        + (y % 8 / 4) * 128
        + (x % 32 / 16) * 64
        + (y % 4 / 2) * 32
        + (y % 2) * 16
        + x % 16;
    add(add(add(add(layer, row)?, col)?, gob)?, intra)
}

fn index(n: u64) -> Result<usize, Error> {
    n.try_into().map_err(|_| Error::Overflow)
}

fn validate(
    d: &TexDesc,
    allocation: &Layout,
    l: u32,
    layer: u32,
    storage: usize,
    linear: usize,
    pitch: usize,
) -> Result<LevelGeometry, Error> {
    let g = allocation.level_geometry(d, l, layer)?;
    if pitch < g.row_bytes as usize {
        return Err(Error::Invalid("linear pitch"));
    }
    if storage < index(allocation.size)? {
        return Err(Error::Bounds);
    }
    let row_count = mul(g.rows.into(), g.slices.into())?;
    let linear_size = add(
        mul(
            row_count - 1,
            pitch.try_into().map_err(|_| Error::Overflow)?,
        )?,
        g.row_bytes.into(),
    )?;
    if linear < index(linear_size)? {
        return Err(Error::Bounds);
    }
    if d.is_linear() && linear_stride(d)? < g.row_bytes {
        return Err(Error::Invalid("storage stride"));
    }
    Ok(g)
}

fn chunks(
    d: &TexDesc,
    g: &LevelGeometry,
    pitch: usize,
    mut copy: impl FnMut(usize, usize, usize) -> Result<(), Error>,
) -> Result<(), Error> {
    let stride = if d.is_linear() { linear_stride(d)? } else { 0 };
    // Geometry comes from level_geometry: both tile shifts are at most 15.
    let block = 512u64 << (g.tile_h + g.tile_d);
    for z in 0..g.slices {
        for y in 0..g.rows {
            let row = mul(
                add(mul(z.into(), g.rows.into())?, y.into())?,
                pitch.try_into().map_err(|_| Error::Overflow)?,
            )?;
            if d.is_linear() {
                copy(
                    index(mul(y.into(), stride.into())?)?,
                    index(row)?,
                    g.row_bytes as usize,
                )?;
                continue;
            }
            // The expensive checked Z/Y geometry is shared by every GOB in
            // this row. Only X's two interleaved bits vary within a 64B GOB.
            let base = add(
                g.base,
                block_linear_offset(0, y, z, g.row_bytes, g.rows, g.tile_h, g.tile_d)?,
            )?;
            let mut x = 0;
            while x < g.row_bytes {
                let gob = add(base, mul(u64::from(x / 64), block)?)?;
                for offset in [0, 64, 256, 320] {
                    if x == g.row_bytes {
                        break;
                    }
                    // Each 16B segment is contiguous. A final partial segment
                    // never reads/writes the GOB's allocation padding.
                    let n = (g.row_bytes - x).min(16);
                    copy(
                        index(add(gob, offset)?)?,
                        index(add(row, x.into())?)?,
                        n as usize,
                    )?;
                    x += n;
                }
            }
        }
    }
    Ok(())
}

/// Block-linear stores, in address order. A pitched-row walk writes 64 bytes
/// into one GOB and the next 64 a full row away, so each 512-byte GOB is filled
/// in eight passes. Filling the GOB first keeps those stores together. The
/// linear side is read in 64-byte strips of the same eight rows.
fn tile_gobs(
    g: &LevelGeometry,
    pitch: usize,
    mut copy: impl FnMut(usize, usize, usize) -> Result<(), Error>,
) -> Result<(), Error> {
    let bh = 1u32 << g.tile_h;
    let bd = 1u32 << g.tile_d;
    let block = 512u64 << (g.tile_h + g.tile_d);
    let rows_per_block = 8 * bh;
    let pitch = u64::try_from(pitch).map_err(|_| Error::Overflow)?;
    for z_block in 0..g.slices.div_ceil(bd) {
        let z0 = z_block * bd;
        let z_count = (g.slices - z0).min(bd);
        for y_block in 0..g.rows.div_ceil(rows_per_block) {
            let y0 = y_block * rows_per_block;
            let origin = add(
                g.base,
                block_linear_offset(0, y0, z0, g.row_bytes, g.rows, g.tile_h, g.tile_d)?,
            )?;
            let mut x0 = 0;
            while x0 < g.row_bytes {
                let width = (g.row_bytes - x0).min(64);
                let column = add(origin, mul(u64::from(x0 / 64), block)?)?;
                for z_in in 0..z_count {
                    let z = z0 + z_in;
                    for gob_y in 0..bh {
                        let y = y0 + gob_y * 8;
                        if y >= g.rows {
                            break;
                        }
                        let lines = (g.rows - y).min(8);
                        let gob = add(
                            column,
                            mul(u64::from(z_in) * u64::from(bh) + u64::from(gob_y), 512)?,
                        )?;
                        for dy in 0..lines {
                            let row = mul(
                                add(mul(u64::from(z), u64::from(g.rows))?, u64::from(y + dy))?,
                                pitch,
                            )?;
                            let mut x = 0;
                            while x < width {
                                let n = (width - x).min(16);
                                copy(
                                    index(add(gob, gob_intra(x, dy))?)?,
                                    index(add(row, u64::from(x0 + x))?)?,
                                    n as usize,
                                )?;
                                x += n;
                            }
                        }
                    }
                }
                x0 += width;
            }
        }
    }
    Ok(())
}

fn gob_intra(x: u32, y: u32) -> u64 {
    let x = u64::from(x);
    let y = u64::from(y);
    (x / 32) * 256 + (y / 4) * 128 + (x / 16 % 2) * 64 + (y / 2 % 2) * 32 + (y % 2) * 16 + x % 16
}

/// Copy one full mip/layer to pitched linear block rows. `storage` begins at
/// the texture allocation, not at the selected mip. BC/ASTC stay compressed.
pub fn detile(
    d: &TexDesc,
    level: u32,
    layer: u32,
    storage: &[u8],
    dst: &mut [u8],
    pitch: usize,
) -> Result<(), Error> {
    image_layout(d)?.detile(d, level, layer, storage, dst, pitch)
}

/// Reverse of detile; padding bytes in the allocation are preserved.
pub fn retile(
    d: &TexDesc,
    level: u32,
    layer: u32,
    src: &[u8],
    pitch: usize,
    storage: &mut [u8],
) -> Result<(), Error> {
    image_layout(d)?.retile(d, level, layer, src, pitch, storage)
}

/// Exact allocation byte ranges written by retile for selected mip/layer slices.
pub fn retile_ranges(
    d: &TexDesc,
    level: u32,
    layer: u32,
    slices: std::ops::Range<u32>,
) -> Result<Vec<std::ops::Range<usize>>, Error> {
    image_layout(d)?.retile_ranges(d, level, layer, slices)
}

impl Layout {
    /// A checked original level geometry fills every byte of a dense
    /// destination exactly once, without reading or zeroing that storage.
    pub(crate) fn detile_dense<'out>(
        &self,
        d: &TexDesc,
        g: &LevelGeometry,
        storage: &[u8],
        dst: &'out mut [MaybeUninit<u8>],
    ) -> Result<&'out [u8], Error> {
        let bytes = mul(mul(g.row_bytes.into(), g.rows.into())?, g.slices.into())?;
        if storage.len() < index(self.size)? || index(bytes)? != dst.len() || bytes == 0 {
            return Err(Error::Bounds);
        }
        if d.is_linear() && linear_stride(d)? < g.row_bytes {
            return Err(Error::Invalid("storage stride"));
        }
        chunks(d, g, g.row_bytes as usize, |s, l, n| {
            let source = storage
                .get(s..s.checked_add(n).ok_or(Error::Overflow)?)
                .ok_or(Error::Bounds)?;
            let target = dst
                .get_mut(l..l.checked_add(n).ok_or(Error::Overflow)?)
                .ok_or(Error::Bounds)?;
            target.write_copy_of_slice(source);
            Ok(())
        })?;
        // Dense row pitch and full level geometry cover every destination byte.
        Ok(unsafe { dst.assume_init_ref() })
    }

    /// Copy using the allocation retained with its original immutable description.
    pub fn detile(
        &self,
        d: &TexDesc,
        level: u32,
        layer: u32,
        storage: &[u8],
        dst: &mut [u8],
        pitch: usize,
    ) -> Result<(), Error> {
        let g = validate(d, self, level, layer, storage.len(), dst.len(), pitch)?;
        chunks(d, &g, pitch, |s, l, n| {
            let source = storage
                .get(s..s.checked_add(n).ok_or(Error::Overflow)?)
                .ok_or(Error::Bounds)?;
            let target = dst
                .get_mut(l..l.checked_add(n).ok_or(Error::Overflow)?)
                .ok_or(Error::Bounds)?;
            target.copy_from_slice(source);
            Ok(())
        })
    }

    /// Reverse of detile; padding bytes in the allocation are preserved.
    pub fn retile(
        &self,
        d: &TexDesc,
        level: u32,
        layer: u32,
        src: &[u8],
        pitch: usize,
        storage: &mut [u8],
    ) -> Result<(), Error> {
        let g = validate(d, self, level, layer, storage.len(), src.len(), pitch)?;
        let mut copy = |s: usize, l: usize, n: usize| {
            let source = src
                .get(l..l.checked_add(n).ok_or(Error::Overflow)?)
                .ok_or(Error::Bounds)?;
            let target = storage
                .get_mut(s..s.checked_add(n).ok_or(Error::Overflow)?)
                .ok_or(Error::Bounds)?;
            target.copy_from_slice(source);
            Ok(())
        };
        if d.is_linear() {
            chunks(d, &g, pitch, &mut copy)
        } else {
            tile_gobs(&g, pitch, &mut copy)
        }
    }

    /// Exact allocation byte ranges written by retile for selected mip/layer slices.
    /// Full GOBs are contiguous; visit their boundaries rather than expanding and
    /// sorting every 16-byte copy operation. Padding and unselected slices stay out.
    pub fn retile_ranges(
        &self,
        d: &TexDesc,
        level: u32,
        layer: u32,
        slices: std::ops::Range<u32>,
    ) -> Result<Vec<std::ops::Range<usize>>, Error> {
        let g = self.level_geometry(d, level, layer)?;
        if slices.start >= slices.end || slices.end > g.slices {
            return Err(Error::Bounds);
        }
        let allocation = index(self.size)?;
        if g.row_bytes == 0 || g.rows == 0 {
            return Err(Error::Invalid("empty slice"));
        }
        let mut ranges = Vec::new();
        let mut append = |start: u64, size: u64| -> Result<(), Error> {
            let start = index(start)?;
            let size = index(size)?;
            let end = start.checked_add(size).ok_or(Error::Overflow)?;
            if end > allocation {
                return Err(Error::Bounds);
            }
            ranges.push(start..end);
            Ok(())
        };
        if d.is_linear() {
            // Linear storage supports one slice and uses the explicit row stride.
            // Keep the same checked walker as detile/retile for that layout.
            chunks(d, &g, g.row_bytes as usize, |start, _, size| {
                append(start as u64, size as u64)
            })?;
        } else {
            for z in slices {
                for y in (0..g.rows).step_by(8) {
                    for x in (0..g.row_bytes).step_by(64) {
                        let width = (g.row_bytes - x).min(64);
                        let height = (g.rows - y).min(8);
                        let at = |x, y| {
                            add(
                                g.base,
                                block_linear_offset(
                                    x,
                                    y,
                                    z,
                                    g.row_bytes,
                                    g.rows,
                                    g.tile_h,
                                    g.tile_d,
                                )?,
                            )
                        };
                        if width == 64 && height == 8 {
                            append(at(x, y)?, 512)?;
                        } else {
                            // Only edge GOBs need individual 16-byte runs. Use
                            // the authoritative address transform for every edge.
                            for dy in 0..height {
                                for dx in (0..width).step_by(16) {
                                    append(at(x + dx, y + dy)?, u64::from((width - dx).min(16)))?;
                                }
                            }
                        }
                    }
                }
            }
        }
        ranges.sort_unstable_by_key(|r| r.start);
        let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
        for range in ranges {
            if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        Ok(merged)
    }
}
