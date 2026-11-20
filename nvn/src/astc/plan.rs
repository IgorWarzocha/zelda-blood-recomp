//! Validate logical compressed rectangles and split them into bounded strips.
use super::{Format, Upload};
use crate::{Error, Surface, TextureRegion, allocation::Span};
use ash::vk;
use std::sync::Arc;

pub(super) const PIXEL_BYTES: u64 = 4 * 1024 * 1024;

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
    pub decoded: u64,
    pub extent: [u32; 2],
    pub copy: vk::BufferImageCopy,
}

pub(super) struct LayerBatch {
    pub upload: usize,
    pub source: u64,
    pub source_len: u64,
    pub stride: u32,
    pub pixels: u64,
    pub extent: [u32; 2],
    pub copy: vk::BufferImageCopy,
}

impl LayerBatch {
    /// Seeded uploads have no ordered captures and write distinct subresources.
    /// Only these uploads may be reordered from layer-major to mip/strip-major.
    pub fn seeded(image: &Surface, uploads: &[Upload]) -> Vec<Self> {
        let info = image.0.info;
        if info.kind != vk::ImageType::TYPE_2D || info.layers < 2 || uploads.len() < 2 {
            return Vec::new();
        }
        let mut strips = uploads
            .iter()
            .enumerate()
            .flat_map(|(i, u)| u.chunks.iter().map(move |c| (i, c)))
            .collect::<Vec<_>>();
        strips.sort_unstable_by_key(|&(i, c)| {
            let r = uploads[i].region;
            (r.level, c.copy.image_offset.y, r.layer)
        });
        let max_layers = image.0.ctx.caps.limits.max_compute_work_group_count[2];
        let mut batches: Vec<Self> = Vec::new();
        for &(i, c) in &strips {
            let u = &uploads[i];
            let source = u.source.offset + c.source;
            let source_end = u.source.offset + u.source.len;
            if let Some(batch) = batches.last_mut() {
                let first = &uploads[batch.upload];
                let region = &mut batch.copy.image_subresource;
                let n = region.layer_count;
                let step = source.checked_sub(batch.source).filter(|&d| d > 0);
                let stride = if n == 1 {
                    step.filter(|d| d % 16 == 0)
                        .and_then(|d| (d / 16).try_into().ok())
                } else {
                    step.filter(|&d| d == u64::from(batch.stride) * 16 * u64::from(n))
                        .map(|_| batch.stride)
                };
                if let Some(stride) = stride
                    && n < max_layers
                    && region.mip_level == u.region.level
                    && region.base_array_layer + n == u.region.layer
                    && batch.copy.image_offset == c.copy.image_offset
                    && batch.extent == c.extent
                    && first.pitch == u.pitch
                    && Arc::ptr_eq(&first.source.buffer, &u.source.buffer)
                    && batch.pixels + c.decoded <= PIXEL_BYTES
                    && (source_end - batch.source) / 16 <= u64::from(u32::MAX)
                {
                    region.layer_count += 1;
                    batch.stride = stride;
                    batch.source_len = source_end - batch.source;
                    batch.pixels += c.decoded;
                    continue;
                }
            }
            batches.push(Self {
                upload: i,
                source,
                source_len: source_end - source,
                stride: 0,
                pixels: c.decoded,
                extent: c.extent,
                copy: c.copy,
            });
        }
        if batches.len() == strips.len() {
            Vec::new()
        } else {
            batches
        }
    }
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
        let rows_per_chunk =
            (PIXEL_BYTES / (pixel_row * u64::from(bh))).min(u64::from(limits[1])) as u32;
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

    pub fn rows(&self) -> u64 {
        self.rows.into()
    }

    pub fn capture(&self, image: &Surface, format: Format, source: Span) -> Result<Upload, Error> {
        let blocks = super::Blocks::get(image, format, self.region)?;
        if source.offset % 4 != 0 || source.len != self.bytes {
            return Err(Error::Invalid("ASTC compressed source bounds or alignment"));
        }
        let copy = blocks.capture(source, self);
        let plan = Self::new(image, format, self.region, blocks.pitch, blocks.slice)?;
        let mut upload = plan.bind(blocks.span)?;
        upload.capture = Some(copy);
        Ok(upload)
    }

    pub fn row_ranges(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        (0..u64::from(self.region.extent[2])).flat_map(move |z| {
            (0..u64::from(self.rows)).map(move |y| (z * self.slice + y * self.pitch, self.row))
        })
    }

    pub fn bind(self, source: Span) -> Result<Upload, Error> {
        if source.offset % 16 != 0 || self.bytes != source.len || self.pitch % 16 != 0 {
            return Err(Error::Invalid("ASTC encoded plane layout"));
        }
        let pitch = u32::try_from(self.pitch / 16)
            .map_err(|_| Error::Invalid("ASTC encoded row overflow"))?;
        Ok(Upload {
            capture: None,
            source,
            region: self.region,
            pitch,
            chunks: self.chunks,
        })
    }
}
