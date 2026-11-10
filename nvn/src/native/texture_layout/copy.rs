// Altered Rust port of tex_deswizzle.c, based on MacNativeGames
// nvn_deswizzle.c b75be8cf (MIT, Copyright (c) 2026 jhaizhou).
use super::{
    Error, LevelGeometry, TexDesc, add, blocks, layout, level_geometry, linear_stride, mul,
};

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
    l: u32,
    layer: u32,
    storage: usize,
    linear: usize,
    pitch: usize,
) -> Result<LevelGeometry, Error> {
    let g = level_geometry(d, l, layer)?;
    if pitch < g.row_bytes as usize {
        return Err(Error::Invalid("linear pitch"));
    }
    if storage < index(layout(d)?.size)? {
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
    let g = validate(d, level, layer, storage.len(), dst.len(), pitch)?;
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
    d: &TexDesc,
    level: u32,
    layer: u32,
    src: &[u8],
    pitch: usize,
    storage: &mut [u8],
) -> Result<(), Error> {
    let g = validate(d, level, layer, storage.len(), src.len(), pitch)?;
    chunks(d, &g, pitch, |s, l, n| {
        let source = src
            .get(l..l.checked_add(n).ok_or(Error::Overflow)?)
            .ok_or(Error::Bounds)?;
        let target = storage
            .get_mut(s..s.checked_add(n).ok_or(Error::Overflow)?)
            .ok_or(Error::Bounds)?;
        target.copy_from_slice(source);
        Ok(())
    })
}

/// Exact allocation byte ranges written by retile for selected mip/layer slices.
/// Uses the same chunk walker; GOB, stride and allocation padding stay excluded.
pub fn retile_ranges(
    d: &TexDesc,
    level: u32,
    layer: u32,
    slices: std::ops::Range<u32>,
) -> Result<Vec<std::ops::Range<usize>>, Error> {
    let g = level_geometry(d, level, layer)?;
    if slices.start >= slices.end || slices.end > g.slices {
        return Err(Error::Bounds);
    }
    let allocation = index(layout(d)?.size)?;
    let slice_bytes = index(mul(g.row_bytes.into(), g.rows.into())?)?;
    if slice_bytes == 0 {
        return Err(Error::Invalid("empty slice"));
    }
    let mut ranges = Vec::new();
    chunks(d, &g, g.row_bytes as usize, |start, linear, size| {
        if !slices.contains(&u32::try_from(linear / slice_bytes).map_err(|_| Error::Overflow)?) {
            return Ok(());
        }
        let end = start.checked_add(size).ok_or(Error::Overflow)?;
        if end > allocation {
            return Err(Error::Bounds);
        }
        ranges.push(start..end);
        Ok(())
    })?;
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
