//! Exact complete-GOB overwrites for a masked block-linear depth import.
use super::{region::Region, window::Window};
use ash::vk;
use std::ops::Range;

const MAX_RECTS: usize = 8;

struct Rect {
    x: Range<usize>,
    y: Range<usize>,
}

pub(super) fn windows(region: &Region, old: &Window, exact: &[Range<u64>]) -> Option<Vec<Window>> {
    let g = region.geometry;
    if region.format.format != vk::Format::D32_SFLOAT
        || old.image.aspects != vk::ImageAspectFlags::DEPTH
        || region.stride != 0
        || region.chunks.len() != 1
        || old.image.extent[2] != 1
        || old.origin[2] != 0
        || g.tile_d != 0
        || (g.block.bytes, g.block.width, g.block.height) != (4, 1, 1)
    {
        return None;
    }

    // Invert the same block-linear GOB order as packed_address. Clip the
    // candidate grid to entirely contained GOBs, including at image edges.
    // The caller's exact mask was already intersected with this Region.
    let [x, y, _] = old.origin;
    let (left, top) = (x.div_ceil(64), y.div_ceil(8));
    let width = ((x + old.row) / 64).checked_sub(left)? as usize;
    let height = ((y + old.rows) / 8).checked_sub(top)? as usize;
    if width == 0
        || height == 0
        || exact.iter().any(|r| {
            r.start < g.base
                || !(r.start - g.base).is_multiple_of(512)
                || !(r.end - g.base).is_multiple_of(512)
        })
    {
        return None;
    }
    let pitch = u64::from(g.row_bytes.div_ceil(64));
    let block = 1u64 << g.tile_h;
    let mut bits = vec![0u64; (width * height).div_ceil(64)];
    for range in exact {
        for gob in (range.start - g.base) / 512..(range.end - g.base) / 512 {
            let tile = gob / block;
            let col = (tile % pitch).checked_sub(u64::from(left))? as usize;
            let row = (tile / pitch * block + gob % block).checked_sub(u64::from(top))? as usize;
            if col >= width || row >= height {
                return None;
            }
            let i = row * width + col;
            bits[i / 64] |= 1 << (i % 64);
        }
    }

    // Each band contributes only its positive horizontal runs. Extend an
    // identical run vertically; do not draw or copy through holes.
    let contains = |i: usize| bits[i / 64] & (1 << (i % 64)) != 0;
    let mut rects = Vec::<Rect>::new();
    for row in 0..height {
        let mut col = 0;
        while col < width {
            if !contains(row * width + col) {
                col += 1;
                continue;
            }
            let start = col;
            col += 1;
            while col < width && contains(row * width + col) {
                col += 1;
            }
            let x = start..col;
            if let Some(rect) = rects.iter_mut().find(|r| r.x == x && r.y.end == row) {
                rect.y.end += 1;
            } else if rects.len() == MAX_RECTS {
                return None;
            } else {
                rects.push(Rect { x, y: row..row + 1 });
            }
        }
    }

    Some(
        rects
            .into_iter()
            .map(|r| {
                let bx = (left + r.x.start as u32) * 64;
                let by = (top + r.y.start as u32) * 8;
                let row = r.x.len() as u32 * 64;
                let rows = r.y.len() as u32 * 8;
                let mut image = old.image;
                image.offset[0] += (bx - x) / 4;
                image.offset[1] += by - y;
                image.extent = [row / 4, rows, 1];
                Window {
                    image,
                    origin: [bx, by, 0],
                    row,
                    rows,
                    size: row * rows,
                }
            })
            .collect(),
    )
}
