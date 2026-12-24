use crate::{
    Error, TextureRegion,
    guest_layout::{Conversion, FormatInfo, LevelGeometry},
};
use ash::vk;
use std::ops::Range;

pub(super) const SCRATCH: u64 = 16 * 1024 * 1024;
const BAD_GEOMETRY: Error = Error::Invalid("GPU alias tile geometry");

/// Cached geometry for one logical image rectangle and its exact byte coverage.
/// It grants no authority: the caller supplies the surviving backing intervals.
pub struct Region {
    pub(super) format: FormatInfo,
    pub(super) geometry: LevelGeometry,
    pub(super) stride: u32,
    pub(super) image: TextureRegion,
    pub(super) chunks: Vec<Chunk>,
    ranges: Vec<Range<u64>>,
}

pub(super) struct Chunk {
    pub image: TextureRegion,
    pub origin: [u32; 3],
    pub row: u32,
    pub rows: u32,
    pub size: u32,
    pub ranges: Vec<Range<u64>>,
}

impl Region {
    pub fn new(
        format: FormatInfo,
        geometry: LevelGeometry,
        stride: u32,
        image: TextureRegion,
    ) -> Result<Self, Error> {
        let g = geometry;
        let b = g.block;
        if format.expand_rgb
            || format.conversion != Conversion::None
            || (format.depth && format.stencil)
        {
            return Err(Error::Invalid(
                "GPU alias tiling needs a byte-identical single-aspect format",
            ));
        }
        if !(1..=32).contains(&b.bytes)
            || !(1..=12).contains(&b.width)
            || !(1..=12).contains(&b.height)
            || image.extent.contains(&0)
            || g.row_bytes == 0
            || g.rows == 0
            || g.slices == 0
            || image
                .offset
                .into_iter()
                .zip(image.extent)
                .any(|(a, b)| a.checked_add(b).is_none())
            || !image.offset[0].is_multiple_of(b.width)
            || !image.offset[1].is_multiple_of(b.height)
            || g.tile_h > 15
            || g.tile_d > 15
            || g.tile_h + g.tile_d > 22
            || g.row_bytes > u32::MAX - 63
            || g.rows > u32::MAX - (8 << g.tile_h)
            || stride != 0 && (stride < g.row_bytes || g.slices != 1)
        {
            return Err(BAD_GEOMETRY);
        }
        let footprint = if stride != 0 {
            u64::from(stride) * u64::from(g.rows - 1) + u64::from(g.row_bytes)
        } else {
            u64::from(g.row_bytes.div_ceil(64))
                .checked_mul(u64::from(g.rows.div_ceil(8 << g.tile_h)))
                .and_then(|n| n.checked_mul(u64::from(g.slices.div_ceil(1 << g.tile_d))))
                .and_then(|n| n.checked_mul(512 << (g.tile_h + g.tile_d)))
                .ok_or(BAD_GEOMETRY)?
        };
        if footprint > u64::from(u32::MAX - 3) || g.base.checked_add(footprint).is_none() {
            return Err(BAD_GEOMETRY);
        }
        let x = (image.offset[0] / b.width)
            .checked_mul(b.bytes)
            .ok_or(BAD_GEOMETRY)?;
        let y = image.offset[1] / b.height;
        let z = image.offset[2];
        let row = image.extent[0]
            .div_ceil(b.width)
            .checked_mul(b.bytes)
            .ok_or(BAD_GEOMETRY)?;
        let rows = image.extent[1].div_ceil(b.height);
        let slices = image.extent[2];
        for (start, n, limit) in [
            (x, row, g.row_bytes),
            (y, rows, g.rows),
            (z, slices, g.slices),
        ] {
            if start >= limit || n > limit - start {
                return Err(BAD_GEOMETRY);
            }
        }
        let max_rows = (SCRATCH / u64::from(row)) as u32;
        if max_rows == 0 {
            return Err(Error::Invalid("GPU alias row exceeds bounded workspace"));
        }
        let max_slices = (max_rows / rows).max(1);
        let mut chunks = Vec::new();
        let mut all = Vec::new();
        let mut dz = 0;
        while dz < slices {
            let depth = (slices - dz).min(max_slices);
            let mut dy = 0;
            while dy < rows {
                let lines = (rows - dy).min(max_rows);
                let origin = [x, y + dy, z + dz];
                let runs = coverage(g, stride, origin, [row, lines, depth])?;
                all.extend(runs.iter().cloned());
                let mut part = image;
                let top = dy * b.height;
                part.offset[1] += top;
                part.offset[2] += dz;
                part.extent[1] = (lines * b.height).min(image.extent[1] - top);
                part.extent[2] = depth;
                chunks.push(Chunk {
                    image: part,
                    origin,
                    row,
                    rows: lines,
                    size: row * lines * depth,
                    ranges: runs,
                });
                dy += lines;
            }
            dz += depth;
        }
        Ok(Self {
            format,
            geometry,
            stride,
            image,
            chunks,
            ranges: merge(all),
        })
    }

    pub fn ranges(&self) -> &[Range<u64>] {
        &self.ranges
    }

    pub fn subresource(&self) -> (u32, u32) {
        (self.image.level, self.image.layer)
    }

    pub fn vk_format(&self) -> vk::Format {
        self.format.format
    }

    pub(crate) fn base(&self) -> u64 {
        self.geometry.base
    }

    pub(crate) fn format_info(&self) -> FormatInfo {
        self.format
    }

    pub(crate) fn same_block(&self, other: &Self) -> bool {
        let (a, b) = (self.geometry.block, other.geometry.block);
        (a.bytes, a.width, a.height) == (b.bytes, b.width, b.height)
    }

    /// Prove a coordinate-preserving layout for two interpretations of the
    /// same physical texels, without requiring identical format, aspect or
    /// relative base. The copy qualifier owns the aspect/format pairing.
    pub(crate) fn same_layout(&self, other: &Self) -> bool {
        let (a, b) = (self.geometry, other.geometry);
        self.image.offset == other.image.offset
            && self.image.extent == other.image.extent
            && self.stride == other.stride
            && (a.row_bytes, a.rows, a.slices, a.tile_h, a.tile_d)
                == (b.row_bytes, b.rows, b.slices, b.tile_h, b.tile_d)
            && self.same_block(other)
    }

    /// Work the alias kernel would dispatch, not the number of authoritative bytes.
    pub fn dispatch_shape(&self, mask: &[Range<u64>]) -> (u64, usize, vk::Format, bool) {
        let partial = mask != self.ranges();
        let (bytes, chunks) = self
            .chunks
            .iter()
            .filter(|c| !partial || super::intersects(&c.ranges, mask))
            .fold((0, 0), |(bytes, n), c| (bytes + u64::from(c.size), n + 1));
        (bytes, chunks, self.format.format, partial)
    }
}

pub(super) fn level_geom(g: LevelGeometry) -> blood_ffi::tiling::LevelGeom {
    blood_ffi::tiling::LevelGeom {
        base: g.base,
        row_bytes: g.row_bytes,
        rows: g.rows,
        slices: g.slices,
        tile_h: g.tile_h,
        tile_d: g.tile_d,
        block_bytes: g.block.bytes,
        block_width: g.block.width,
        block_height: g.block.height,
    }
}

pub(super) fn coverage(
    g: LevelGeometry,
    stride: u32,
    origin: [u32; 3],
    extent: [u32; 3],
) -> Result<Vec<Range<u64>>, Error> {
    blood_ffi::tiling::coverage(level_geom(g), stride, origin, extent).ok_or(BAD_GEOMETRY)
}

pub(super) fn merge(runs: Vec<Range<u64>>) -> Vec<Range<u64>> {
    blood_ffi::tiling::merge_ranges(runs)
}

pub(super) fn intersection(a: &[Range<u64>], b: &[Range<u64>]) -> Vec<Range<u64>> {
    blood_ffi::tiling::intersect_ranges(a, b)
}

impl Region {
    /// Original image rectangle for this immutable layout, without byte authority.
    pub fn texture_region(&self) -> TextureRegion {
        self.image
    }

    pub(crate) fn aspect(&self) -> vk::ImageAspectFlags {
        self.image.aspects
    }
}
