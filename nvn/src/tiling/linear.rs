//! Direct transfers for byte-identical linear aliases, including sparse masks
//! of complete format blocks. Arbitrary byte masks retain the tiling kernel.
use super::Region;
use crate::{PhysicalSlice, Surface, TextureRegion, region::TransferRegions};
use ash::vk;
use std::ops::Range;

const MAX_RECTS: usize = 256;
const MAX_ROWS: usize = 4096;

pub(super) fn qualify(
    image: &Surface,
    raw: &PhysicalSlice,
    region: &Region,
    exact: &[Range<u64>],
    reverse: bool,
) -> Option<TransferRegions> {
    let g = region.geometry;
    let b = g.block;
    if region.stride == 0
        || region.stride > i32::MAX as u32
        || region.stride % b.bytes != 0
        || g.slices != 1
        || region.image.offset[2] != 0
        || region.image.extent[2] != 1
        || region.aspect() != vk::ImageAspectFlags::COLOR
        || image.0.astc.is_some()
        || image.0.format != image.0.info.format
    {
        return None;
    }
    let pitch = u64::from(region.stride);
    let block_bytes = u64::from(b.bytes);
    let row_length = (region.stride / b.bytes).checked_mul(b.width)?;
    let make_copy = |rect: TextureRegion| {
        let prepared = rect.prepare(image).ok()?;
        let offset = g
            .base
            .checked_add(u64::from(rect.offset[1] / b.height).checked_mul(pitch)?)?
            .checked_add(u64::from(rect.offset[0] / b.width).checked_mul(block_bytes)?)?;
        let mut copy = prepared.copy;
        copy.buffer_offset = raw.span.offset.checked_add(offset)?;
        if copy.buffer_offset % 4 != 0 || copy.buffer_offset % block_bytes != 0 {
            return None;
        }
        copy.buffer_row_length = row_length;
        Some(copy)
    };
    let regions = if exact == region.ranges() {
        vec![make_copy(region.image)?]
    } else {
        // Split at pitch boundaries and merge vertically adjacent equal-width
        // strips. No rectangle may include padding or an unauthorized block.
        let x0 = region.image.offset[0] / b.width;
        let y0 = region.image.offset[1] / b.height;
        let x1 = x0.checked_add(region.image.extent[0].div_ceil(b.width))?;
        let y1 = y0.checked_add(region.image.extent[1].div_ceil(b.height))?;
        let mut rects: Vec<[u32; 4]> = Vec::new();
        let mut rows = 0;
        for r in exact {
            let mut at = r.start.checked_sub(g.base)?;
            let end = r.end.checked_sub(g.base)?;
            while at < end {
                rows += 1;
                if rows > MAX_ROWS {
                    return None;
                }
                let y = u32::try_from(at / pitch).ok()?;
                let x_byte = at % pitch;
                let stop = end.min(at.checked_add(pitch - x_byte)?);
                let len = stop - at;
                if x_byte % block_bytes != 0 || len % block_bytes != 0 {
                    return None;
                }
                let x = u32::try_from(x_byte / block_bytes).ok()?;
                let right = x.checked_add(u32::try_from(len / block_bytes).ok()?)?;
                if x < x0 || right > x1 || y < y0 || y >= y1 {
                    return None;
                }
                if let Some(last) = rects.last_mut()
                    && last[0] == x
                    && last[1] == right
                    && last[3] == y
                {
                    last[3] = y + 1;
                } else {
                    if rects.len() == MAX_RECTS {
                        return None;
                    }
                    rects.push([x, right, y, y + 1]);
                }
                at = stop;
            }
        }
        let right = region.image.offset[0].checked_add(region.image.extent[0])?;
        let bottom = region.image.offset[1].checked_add(region.image.extent[1])?;
        rects
            .into_iter()
            .map(|[x0, x1, y0, y1]| {
                let x = x0.checked_mul(b.width)?;
                let y = y0.checked_mul(b.height)?;
                let w = x1.checked_mul(b.width)?.min(right).checked_sub(x)?;
                let h = y1.checked_mul(b.height)?.min(bottom).checked_sub(y)?;
                make_copy(TextureRegion {
                    offset: [x, y, 0],
                    extent: [w, h, 1],
                    ..region.image
                })
            })
            .collect::<Option<Vec<_>>>()?
    };
    let start = exact.first()?.start;
    let end = exact.last()?.end;
    Some(TransferRegions {
        image: image.clone(),
        buffer: raw.slice(start, end - start).ok()?.span,
        ranges: if exact.len() == 1 {
            Vec::new()
        } else {
            exact
                .iter()
                .map(|r| r.start - start..r.end - start)
                .collect()
        },
        read: reverse,
        regions,
    })
}
