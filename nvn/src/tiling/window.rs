//! Invert the original GOB tile order to bound partial native copy windows.
//! The original byte mask still qualifies every store/read, including holes.
use super::region::{Chunk, Region, coverage};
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
        let min = chunk.ranges.first()?.start;
        let max = chunk.ranges.last()?.end;
        let w_in = blood_ffi::tiling::WindowIn {
            origin_x: chunk.origin[0],
            origin_y: chunk.origin[1],
            origin_z: chunk.origin[2],
            row: chunk.row,
            rows: chunk.rows,
            depth: chunk.image.extent[2],
            size: chunk.size,
            img_off_x: chunk.image.offset[0],
            img_off_y: chunk.image.offset[1],
            img_off_z: chunk.image.offset[2],
            img_ext_x: chunk.image.extent[0],
            img_ext_y: chunk.image.extent[1],
            img_ext_z: chunk.image.extent[2],
        };
        let out = blood_ffi::tiling::narrow_window(
            super::region::level_geom(region.geometry),
            region.stride,
            w_in,
            min,
            max,
            mask,
        )?;
        let mut image = chunk.image;
        image.offset = [out.img_off_x, out.img_off_y, out.img_off_z];
        image.extent = [out.img_ext_x, out.img_ext_y, out.img_ext_z];
        Some(Self {
            image,
            origin: [out.origin_x, out.origin_y, out.origin_z],
            row: out.row,
            rows: out.rows,
            size: out.size,
        })
    }
}

// Both sets are sorted and disjoint. Count only their intersection, without
// allocating another authority list or mistaking pitch/GOB padding for texels.
fn covered_bytes(ranges: &[Range<u64>], mask: &[Range<u64>]) -> u64 {
    blood_ffi::tiling::covered_bytes(ranges, mask)
}

/// Select the conversion windows before acquiring shader masks or device scratch.
pub(super) struct Windows {
    pub rects: Vec<(Window, bool)>,
    pub full_fallbacks: usize,
}

impl Windows {
    pub(crate) fn new(region: &Region, exact: &[Range<u64>], masked: bool) -> Self {
        let mut plan = Self {
            rects: Vec::with_capacity(region.chunks.len()),
            full_fallbacks: 0,
        };
        for chunk in &region.chunks {
            let Some((window, partial)) = Window::select(region, chunk, exact, masked) else {
                continue;
            };
            plan.full_fallbacks += usize::from(partial && window.size == chunk.size);
            plan.rects.push((window, partial));
        }
        plan
    }

    pub fn masked(&self) -> bool {
        self.rects.iter().any(|(_, masked)| *masked)
    }
}
