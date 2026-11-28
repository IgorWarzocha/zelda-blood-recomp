//! Invert the original GOB tile order to bound partial native copy windows.
//! The original byte mask still qualifies every store/read, including holes.
use super::{
    islands,
    region::{Chunk, Region, coverage},
};
use crate::TextureRegion;
use std::ops::Range;

#[derive(Clone)]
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

    /// Return no window when no byte belongs to the chunk. A full rectangle
    /// needs no ownership mask or old-image seed. For a narrowed candidate,
    /// certify both complete coverage and equal cardinality to the original
    /// chunk's selected bytes before dropping its mask.
    pub(super) fn select(
        region: &Region,
        chunk: &Chunk,
        mask: &[Range<u64>],
        masked: bool,
    ) -> Option<(Self, bool)> {
        if !masked {
            return Some((Self::full(chunk), false));
        }
        let selected = covered_bytes(&chunk.ranges, mask);
        if selected == 0 {
            return None;
        }
        if selected == u64::from(chunk.size) {
            return Some((Self::full(chunk), false));
        }
        let Some(window) = Self::narrow(region, chunk, mask) else {
            return Some((Self::full(chunk), true));
        };
        // Geometry coverage is computed only for a candidate that can be a
        // complete overwrite. Never infer authority from an enclosing box.
        let full = selected == u64::from(window.size)
            && coverage(
                region.geometry,
                region.stride,
                window.origin,
                [window.row, window.rows, window.image.extent[2]],
            )
            .is_ok_and(|runs| covered_bytes(&runs, mask) == selected);
        Some((window, !full))
    }

    fn narrow(region: &Region, chunk: &Chunk, mask: &[Range<u64>]) -> Option<Self> {
        // No extra dispatch/copy per chunk. Only try small partial windows
        // when the inverse can be evaluated without a fragmented mask walk.
        let min = chunk.ranges.first()?.start;
        let max = chunk.ranges.last()?.end;
        let mask =
            &mask[mask.partition_point(|r| r.end <= min)..mask.partition_point(|r| r.start < max)];
        if chunk.size < 64 << 10 && mask.len() > 8 {
            return None;
        }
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

// Both sets are sorted and disjoint. Count only their intersection, without
// allocating another authority list or mistaking pitch/GOB padding for texels.
fn covered_bytes(ranges: &[Range<u64>], mask: &[Range<u64>]) -> u64 {
    let mut bytes = 0;
    let mut cursor = 0;
    for range in ranges {
        cursor += mask[cursor..].partition_point(|r| r.end <= range.start);
        for owned in &mask[cursor..] {
            if owned.start >= range.end {
                break;
            }
            bytes += range.end.min(owned.end) - range.start.max(owned.start);
        }
    }
    bytes
}

/// Select the conversion windows before acquiring shader masks or device scratch.
pub(super) struct Windows {
    pub rects: Vec<(Window, bool)>,
    pub island_envelope: u32,
    pub full_fallbacks: usize,
    pub decline: &'static str,
}

impl Windows {
    pub fn select(
        region: &Region,
        exact: &[Range<u64>],
        masked: bool,
        can_split: bool,
        texel_islands: bool,
    ) -> Self {
        let mut plan = Self {
            rects: Vec::with_capacity(region.chunks.len()),
            island_envelope: 0,
            full_fallbacks: 0,
            decline: "none",
        };
        for chunk in &region.chunks {
            let Some((window, partial)) = Window::select(region, chunk, exact, masked) else {
                continue;
            };
            if partial && can_split {
                match islands::windows(region, &window, exact, texel_islands) {
                    Ok(rects) => {
                        plan.island_envelope = window.size;
                        plan.rects.extend(rects.into_iter().map(|r| (r, false)));
                        continue;
                    }
                    Err(reason) => plan.decline = reason,
                }
            } else if partial {
                plan.decline = "masked_format_or_alignment";
            }
            plan.full_fallbacks += usize::from(partial && window.size == chunk.size);
            plan.rects.push((window, partial));
        }
        plan
    }

    pub fn masked(&self) -> bool {
        self.rects.iter().any(|(_, masked)| *masked)
    }

    pub fn islands(&self) -> usize {
        if self.island_envelope == 0 {
            0
        } else {
            self.rects.len()
        }
    }
}
