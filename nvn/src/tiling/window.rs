//! Invert the original GOB tile order to bound partial native copy windows.
//! The original byte mask still qualifies every store/read, including holes.
use super::region::{Chunk, Region};
use crate::TextureRegion;
use std::ops::Range;

pub(super) struct Window {
    pub image: TextureRegion,
    pub origin: [u32; 3],
    pub row: u32,
    pub rows: u32,
    pub size: u32,
}

impl Window {
    pub(super) fn full(c: &Chunk) -> Self {
        Self {
            image: c.image,
            origin: c.origin,
            row: c.row,
            rows: c.rows,
            size: c.size,
        }
    }

    pub(super) fn narrow(region: &Region, chunk: &Chunk, mask: &[Range<u64>]) -> Option<Self> {
        // Record no extra dispatch/copy per chunk and bound inverse planning.
        if chunk.size < 64 << 10 {
            return None;
        }
        let min = chunk.ranges.first()?.start;
        let max = chunk.ranges.last()?.end;
        let mask =
            &mask[mask.partition_point(|r| r.end <= min)..mask.partition_point(|r| r.start < max)];
        let envelope = mask.first()?.start..mask.last()?.end;
        // For heavily fragmented masks a single conservative GOB envelope
        // keeps CPU planning bounded. The shader still receives every hole.
        let mask = if mask.len() > 256 {
            std::slice::from_ref(&envelope)
        } else {
            mask
        };

        let g = region.geometry;
        let bh = 1u64 << g.tile_h;
        let bd = 1u64 << g.tile_d;
        let gx = u64::from(g.row_bytes.div_ceil(64));
        let gy = u64::from(g.rows).div_ceil(8 * bh);
        let tile = bh * bd;
        let plane = tile * gx * gy;
        let mut lo = [u64::MAX; 3];
        let mut hi = [0; 3];
        for run in mask {
            let start = run.start.max(min).checked_sub(g.base)?;
            let end = run.end.min(max).checked_sub(g.base)?.checked_sub(1)?;
            let (a, b) = if region.stride != 0 {
                let pitch = u64::from(region.stride);
                let [left, right] = digit(start, end, 1, pitch);
                ([left, start / pitch, 0], [right + 1, end / pitch + 1, 1])
            } else {
                let [first, last] = [start / 512, end / 512];
                // Outer tile digits are Z, Y, X; inside a tile, Z then Y.
                // Within a GOB we keep all 64 bytes × 8 rows. Crossed
                // radix boundaries conservatively widen only that axis.
                let [x0, x1] = digit(first, last, tile, gx);
                let [y0, y1] = digit(first, last, tile * gx, gy);
                let [iy0, iy1] = digit(first, last, 1, bh);
                let [z0, z1] = digit(first, last, bh, bd);
                (
                    [x0 * 64, (y0 * bh + iy0) * 8, first / plane * bd + z0],
                    [
                        (x1 + 1) * 64,
                        (y1 * bh + iy1 + 1) * 8,
                        last / plane * bd + z1 + 1,
                    ],
                )
            };
            for i in 0..3 {
                lo[i] = lo[i].min(a[i]);
                hi[i] = hi[i].max(b[i]);
            }
        }

        let block = g.block;
        let bytes = u64::from(block.bytes);
        lo[0] = lo[0] / bytes * bytes;
        hi[0] = hi[0].next_multiple_of(bytes);
        let origin = chunk.origin.map(u64::from);
        let counts = [chunk.row, chunk.rows, chunk.image.extent[2]].map(u64::from);
        for i in 0..3 {
            lo[i] = lo[i].max(origin[i]);
            hi[i] = hi[i].min(origin[i] + counts[i]);
            if hi[i] <= lo[i] {
                return None;
            }
        }
        let [row, rows, depth] = std::array::from_fn(|i| (hi[i] - lo[i]) as u32);
        let size = row * rows * depth;
        if size > chunk.size / 4 * 3 {
            return None;
        }
        let mut image = chunk.image;
        let delta = [
            ((lo[0] - origin[0]) / bytes) as u32 * block.width,
            (lo[1] - origin[1]) as u32 * block.height,
            (lo[2] - origin[2]) as u32,
        ];
        let extent = [row / block.bytes * block.width, rows * block.height, depth];
        for i in 0..3 {
            image.offset[i] += delta[i];
            image.extent[i] = extent[i].min(image.extent[i] - delta[i]);
        }
        Some(Self {
            image,
            origin: lo.map(|v| v as u32),
            row,
            rows,
            size,
        })
    }
}

fn digit(first: u64, last: u64, stride: u64, radix: u64) -> [u64; 2] {
    let (first, last) = (first / stride, last / stride);
    if first / radix == last / radix {
        [first % radix, last % radix]
    } else {
        [0, radix - 1]
    }
}
