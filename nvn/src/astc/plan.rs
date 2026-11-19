//! Validate logical compressed rectangles and split them into bounded strips.
use super::{Format, Upload, Workspace, workspace::Source};
use crate::{Error, Surface, TextureRegion, allocation::Span};
use ash::vk;

pub(super) const PIXEL_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const BLOCK_BYTES: u64 = 1024 * 1024;

pub(super) struct Plan {
    region: TextureRegion,
    row: u64,
    pitch: u64,
    slice: u64,
    rows: u32,
    pub bytes: u64,
    chunks: Vec<Chunk>,
}

pub(super) struct Chunk {
    pub source: u64,
    pub compressed: u64,
    pub decoded: u64,
    pub extent: [u32; 2],
    pub copy: vk::BufferImageCopy,
    /// Packed copies use the one contiguous region recorded on demand.
    pub pitched: Vec<vk::BufferCopy>,
}

impl Plan {
    pub fn new(
        image: &Surface,
        format: Format,
        region: TextureRegion,
        row_bytes: u64,
        image_bytes: u64,
    ) -> Result<Self, Error> {
        use vk::ImageAspectFlags as A;
        let info = image.0.info;
        if region.level >= info.levels
            || region.layer >= info.layers
            || region.aspects != A::COLOR
            || region.extent.contains(&0)
        {
            return Err(Error::Invalid("ASTC subresource"));
        }
        let [bw, bh] = format.block;
        for (i, align) in [bw, bh, 1].into_iter().enumerate() {
            let mip = (info.extent[i] >> region.level).max(1);
            let off = region.offset[i];
            let len = region.extent[i];
            if off >= mip
                || len > mip - off
                || off % align != 0
                || len % align != 0 && len != mip - off
            {
                return Err(Error::Invalid("ASTC rectangle bounds or block alignment"));
            }
        }
        let [width, height, depth] = region.extent;
        let blocks = width.div_ceil(bw);
        let rows = height.div_ceil(bh);
        let row = u64::from(blocks) * 16;
        let pitch = if row_bytes == 0 { row } else { row_bytes };
        let last_row = pitch
            .checked_mul(u64::from(rows - 1))
            .and_then(|n| n.checked_add(row))
            .ok_or(Error::Invalid("ASTC pitch overflow"))?;
        let slice = if image_bytes == 0 && depth > 1 {
            pitch
                .checked_mul(u64::from(rows))
                .ok_or(Error::Invalid("ASTC slice pitch overflow"))?
        } else if image_bytes == 0 {
            last_row
        } else {
            image_bytes
        };
        if pitch < row || slice < last_row || pitch % 4 != 0 || slice % 4 != 0 {
            return Err(Error::Invalid("ASTC compressed pitch"));
        }
        let bytes = slice
            .checked_mul(u64::from(depth - 1))
            .and_then(|n| n.checked_add(last_row))
            .ok_or(Error::Invalid("ASTC source size overflow"))?;
        let pixel_row = u64::from(width) * 4;
        let limits = image.0.ctx.caps.limits.max_compute_work_group_count;
        let rows_per_chunk = (PIXEL_BYTES / (pixel_row * u64::from(bh)))
            .min(BLOCK_BYTES / row)
            .min(u64::from(limits[1])) as u32;
        if rows_per_chunk == 0 || blocks.div_ceil((64 / (bw * bh)).max(1)) > limits[0] {
            return Err(Error::Invalid("ASTC decoder strip exceeds device limits"));
        }
        let mut chunks = Vec::new();
        let [x, y, z] = region.offset;
        for dz in 0..depth {
            let mut dy = 0;
            while dy < rows {
                let count = (rows - dy).min(rows_per_chunk);
                let strip_height = (count * bh).min(height - dy * bh);
                let source = u64::from(dz) * slice + u64::from(dy) * pitch;
                chunks.push(Chunk {
                    source,
                    compressed: u64::from(count) * row,
                    decoded: u64::from(strip_height) * pixel_row,
                    extent: [width, strip_height],
                    copy: vk::BufferImageCopy::default()
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(A::COLOR)
                                .mip_level(region.level)
                                .base_array_layer(region.layer)
                                .layer_count(1),
                        )
                        .image_offset(vk::Offset3D {
                            x: x as i32,
                            y: (y + dy * bh) as i32,
                            z: (z + dz) as i32,
                        })
                        .image_extent(vk::Extent3D {
                            width,
                            height: strip_height,
                            depth: 1,
                        }),
                    pitched: if row != pitch && count > 1 {
                        (0..u64::from(count))
                            .map(|r| vk::BufferCopy {
                                src_offset: source + r * pitch,
                                dst_offset: r * row,
                                size: row,
                            })
                            .collect()
                    } else {
                        Vec::new()
                    },
                });
                dy += count;
            }
        }
        Ok(Self {
            region,
            row,
            pitch,
            slice,
            rows,
            bytes,
            chunks,
        })
    }

    pub fn packed(&self) -> bool {
        (self.rows == 1 || self.pitch == self.row)
            && (self.region.extent[2] == 1 || self.slice == self.row * u64::from(self.rows))
    }

    pub fn row_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        (0..u64::from(self.region.extent[2])).flat_map(move |z| {
            (0..u64::from(self.rows)).map(move |y| (z * self.slice + y * self.pitch, self.row))
        })
    }

    pub fn bind(mut self, workspace: &Workspace, source: Span) -> Result<Upload, Error> {
        if source.offset % 4 != 0 {
            return Err(Error::Invalid("unaligned ASTC compressed source"));
        }
        // Chunk offsets are absolute in the source buffer after installation.
        for c in &mut self.chunks {
            c.source += source.offset;
            for row in &mut c.pitched {
                row.src_offset += source.offset;
            }
        }
        let binding = if self.packed() {
            workspace.source(&source)?
        } else {
            Source::Staged
        };
        Ok(Upload {
            source,
            region: self.region,
            binding,
            chunks: self.chunks,
        })
    }
}
