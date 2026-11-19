//! Region access to the coherent guest backing, in native block format.
use super::{Error, texture_layout as layout};
use crate::native::DeviceSession;
use crate::record::{CopyRegion, TextureView};

pub(super) enum Buffer {
    Cpu(u64),
    Gpu(u64),
}

pub(super) struct Region {
    pub bytes: Vec<u8>,
    pub row: usize,
    pub rows: usize,
    pub slices: usize,
}

impl Region {
    pub(super) fn strides(&self, row: u64, image: u64) -> Result<(usize, usize), Error> {
        let row = if row == 0 {
            self.row
        } else {
            usize::try_from(row).map_err(|_| Error::Argument)?
        };
        let min_image = row.checked_mul(self.rows).ok_or(Error::Argument)?;
        let image = if image == 0 {
            min_image
        } else {
            usize::try_from(image).map_err(|_| Error::Argument)?
        };
        if row < self.row || image < min_image {
            return Err(Error::Argument);
        }
        Ok((row, image))
    }
}

struct Plan {
    desc: layout::TexDesc,
    level: u32,
    layer: u32,
    x: usize,
    y: usize,
    z: u32,
    size: usize,
    region: Region,
}

impl Plan {
    fn new(
        texture: &super::texture::Texture,
        view: Option<TextureView>,
        r: CopyRegion,
    ) -> Result<Self, Error> {
        let mut plan = Self::metadata(texture, view, r)?;
        plan.region.bytes = vec![0; plan.size];
        Ok(plan)
    }

    fn metadata(
        texture: &super::texture::Texture,
        view: Option<TextureView>,
        r: CopyRegion,
    ) -> Result<Self, Error> {
        let desc = texture.desc;
        if desc.samples > 1 || desc.target == 10 {
            return Err(Error::Unsupported("multisample/buffer texel region".into()));
        }
        if view.is_some_and(|v| v.set_format && u32::from(v.format) != desc.format) {
            return Err(Error::Unsupported(
                "format-reinterpreting texel region".into(),
            ));
        }
        let level = view
            .filter(|v| v.set_levels)
            .map_or(0, |v| u32::from(v.base_level));
        if level >= desc.level_count() {
            return Err(Error::Argument);
        }
        let layer = view
            .filter(|v| v.set_layers)
            .map_or(0, |v| u32::from(v.min_layer));
        let [x, y, z, width, height, depth] = [r.x, r.y, r.z, r.width, r.height, r.depth]
            .map(|v| u32::try_from(v).map_err(|_| Error::Argument));
        let (x, y, z, width, height, depth) = (x?, y?, z?, width?, height?, depth?);
        let w = (desc.width >> level).max(1);
        let h = if matches!(desc.target, 0 | 3) {
            1
        } else {
            (desc.height >> level).max(1)
        };
        let volume = desc.target == 2;
        let layers = texture.layout.layers;
        let d = if volume {
            (desc.depth >> level).max(1)
        } else {
            let selected = super::texture_view::subresource_range(
                layer,
                view.filter(|v| v.set_layers)
                    .map_or(0, |v| u32::from(v.layers)),
                layers,
            )?;
            selected.end - selected.start
        };
        if width == 0
            || height == 0
            || depth == 0
            || x.checked_add(width).is_none_or(|e| e > w)
            || y.checked_add(height).is_none_or(|e| e > h)
            || z.checked_add(depth).is_none_or(|e| e > d)
            || layer >= layers
            || (!volume && layer.checked_add(d).is_none_or(|e| e > layers))
        {
            return Err(Error::Argument);
        }
        let block = layout::format_info(desc.format)
            .map_err(layout_error)?
            .block;
        if x % block.width != 0
            || y % block.height != 0
            || (width % block.width != 0 && x + width != w)
            || (height % block.height != 0 && y + height != h)
        {
            return Err(Error::Argument);
        }
        let row = usize::try_from(u64::from(width.div_ceil(block.width)) * u64::from(block.bytes))
            .map_err(|_| Error::Argument)?;
        let rows = height.div_ceil(block.height) as usize;
        let slices = depth as usize;
        let size = row
            .checked_mul(rows)
            .and_then(|n| n.checked_mul(slices))
            .ok_or(Error::Argument)?;
        Ok(Self {
            desc,
            level,
            layer,
            x: (x / block.width) as usize * block.bytes as usize,
            y: (y / block.height) as usize,
            z,
            size,
            region: Region {
                bytes: Vec::new(),
                row,
                rows,
                slices,
            },
        })
    }
}

impl DeviceSession {
    /// Exact GPU buffer read/write ranges used by copy_texture_buffer. Keep
    /// strided holes and adjacent-pool row transfers out of bulk visibility
    /// resolution, just as the actual copy does.
    pub(super) fn texture_copy_buffer_ranges(
        &self,
        serial: u64,
        view: Option<TextureView>,
        region: CopyRegion,
        address: u64,
        row: u64,
        image: u64,
    ) -> Result<Vec<(u64, u64)>, Error> {
        let texture = self
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let plan = Plan::metadata(&texture, view, region)?;
        let packed = &plan.region;
        let (row_stride, image_stride) = packed.strides(row, image)?;
        let tight_image = packed.row.checked_mul(packed.rows).ok_or(Error::Argument)?;
        if row_stride == packed.row && image_stride == tight_image {
            let pool = self.gpu_pool(address)?;
            if (address - pool.base)
                .checked_add(plan.size as u64)
                .is_some_and(|end| end <= pool.size)
            {
                return Ok(vec![(address, plan.size as u64)]);
            }
        }
        let mut ranges = Vec::new();
        for slice in 0..packed.slices {
            for row in 0..packed.rows {
                let offset = slice
                    .checked_mul(image_stride)
                    .and_then(|v| row.checked_mul(row_stride).and_then(|r| v.checked_add(r)))
                    .ok_or(Error::Argument)?;
                ranges.push((
                    address.checked_add(offset as u64).ok_or(Error::Argument)?,
                    packed.row as u64,
                ));
            }
        }
        Ok(ranges)
    }

    pub(super) fn texture_region(
        &self,
        serial: u64,
        view: Option<TextureView>,
        region: CopyRegion,
        source: Option<&[u8]>,
    ) -> Result<Region, Error> {
        let texture = self
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let mut plan = Plan::new(&texture, view, region)?;
        if source.is_some_and(|bytes| bytes.len() != plan.region.bytes.len()) {
            return Err(Error::Argument);
        }
        let size = usize::try_from(texture.layout.size).map_err(|_| Error::Argument)?;
        let original = self.gpu_read(texture.storage, size)?;
        let mut storage = original.clone();
        for slice in 0..plan.region.slices {
            let z = plan.z + slice as u32;
            let layer = if plan.desc.target == 2 {
                plan.layer
            } else {
                plan.layer + z
            };
            let geo = texture
                .layout
                .level_geometry(&texture.desc, plan.level, layer)
                .map_err(layout_error)?;
            let full_row = geo.row_bytes as usize;
            let full_image = full_row
                .checked_mul(geo.rows as usize)
                .ok_or(Error::Argument)?;
            let mut linear = vec![
                0;
                full_image
                    .checked_mul(geo.slices as usize)
                    .ok_or(Error::Argument)?
            ];
            texture
                .layout
                .detile(
                    &plan.desc,
                    plan.level,
                    layer,
                    &storage,
                    &mut linear,
                    full_row,
                )
                .map_err(layout_error)?;
            let base = if plan.desc.target == 2 {
                z as usize * full_image
            } else {
                0
            };
            for row in 0..plan.region.rows {
                let start = base + (plan.y + row) * full_row + plan.x;
                let packed = (slice * plan.region.rows + row) * plan.region.row;
                let range = linear
                    .get_mut(start..start + plan.region.row)
                    .ok_or(Error::Argument)?;
                if let Some(source) = source {
                    range.copy_from_slice(&source[packed..packed + plan.region.row]);
                } else {
                    plan.region.bytes[packed..packed + plan.region.row].copy_from_slice(range);
                }
            }
            if source.is_some() {
                texture
                    .layout
                    .retile(
                        &plan.desc,
                        plan.level,
                        layer,
                        &linear,
                        full_row,
                        &mut storage,
                    )
                    .map_err(layout_error)?;
            }
        }
        if source.is_some() {
            self.gpu_write_if_unchanged(texture.storage, &original, &storage)?;
        }
        Ok(plan.region)
    }

    /// GPU transfers validate geometry without reading canonical texels.
    pub(super) fn validate_texture_region(
        &self,
        serial: u64,
        view: Option<TextureView>,
        region: CopyRegion,
    ) -> Result<(), Error> {
        let texture = self
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        Plan::metadata(&texture, view, region).map(|_| ())
    }

    pub(super) fn copy_texture_buffer(
        &self,
        serial: u64,
        view: Option<TextureView>,
        region: CopyRegion,
        buffer: Buffer,
        row: u64,
        image: u64,
        to_texture: bool,
    ) -> Result<(), Error> {
        // Upload fills every packed byte below. Reading and detiling the old
        // destination here would be discarded; texture_region(Some) still
        // observes it once when preserving texels outside the written region.
        let mut packed = if to_texture {
            let texture = self
                .shared
                .textures
                .get(&serial)
                .ok_or(Error::Object(serial))?;
            Plan::new(&texture, view, region)?.region
        } else {
            self.texture_region(serial, view, region, None)?
        };
        let (row_stride, image_stride) = packed.strides(row, image)?;
        let tight_image = packed.row.checked_mul(packed.rows).ok_or(Error::Argument)?;
        let tight = row_stride == packed.row && image_stride == tight_image;
        // A packed GPU address range may still cross two adjacent pools. The
        // established row path allows that; do not turn a valid transfer into
        // a new whole-pool bounds error merely to coalesce it.
        let one_range = tight
            && match buffer {
                Buffer::Cpu(_) => true,
                Buffer::Gpu(address) => {
                    let pool = self.gpu_pool(address)?;
                    (address - pool.base)
                        .checked_add(packed.bytes.len() as u64)
                        .is_some_and(|end| end <= pool.size)
                }
            };
        if one_range {
            match (to_texture, &buffer) {
                (true, Buffer::Cpu(address)) => {
                    packed.bytes = self.read(*address, packed.bytes.len())?
                }
                (true, Buffer::Gpu(address)) => {
                    packed.bytes = self.uniform_read(*address, packed.bytes.len())?
                }
                (false, Buffer::Cpu(address)) => self.write(*address, &packed.bytes)?,
                (false, Buffer::Gpu(address)) => self.gpu_write(*address, &packed.bytes)?,
            }
        } else {
            // Preserve the exact strided read/write set: padding is not data
            // and can be unmapped. No bulk read of holes or scalar retry after
            // an actual failed bulk observation.
            for slice in 0..packed.slices {
                for row in 0..packed.rows {
                    let offset = slice
                        .checked_mul(image_stride)
                        .and_then(|v| row.checked_mul(row_stride).and_then(|r| v.checked_add(r)))
                        .ok_or(Error::Argument)?;
                    let base = match buffer {
                        Buffer::Cpu(base) | Buffer::Gpu(base) => base,
                    };
                    let address = base.checked_add(offset as u64).ok_or(Error::Argument)?;
                    let index = (slice * packed.rows + row) * packed.row;
                    let bytes = &mut packed.bytes[index..index + packed.row];
                    if to_texture {
                        let source = match buffer {
                            Buffer::Cpu(_) => self.read(address, bytes.len())?,
                            Buffer::Gpu(_) => self.uniform_read(address, bytes.len())?,
                        };
                        bytes.copy_from_slice(&source);
                    } else {
                        match buffer {
                            Buffer::Cpu(_) => self.write(address, bytes)?,
                            Buffer::Gpu(_) => self.gpu_write(address, bytes)?,
                        }
                    }
                }
            }
        }
        if to_texture {
            self.texture_region(serial, view, region, Some(&packed.bytes))?;
        }
        Ok(())
    }
}

fn layout_error(error: layout::Error) -> Error {
    Error::Unsupported(format!("texture region: {error:?}"))
}
