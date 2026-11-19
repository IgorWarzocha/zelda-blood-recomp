use crate::{
    Device, Error, Readback, Recorder, Surface,
    allocation::{Buffer, Span},
    commands::Op,
    texture::{aspects, block_geometry},
};
use ash::vk;
use std::sync::Arc;
#[derive(Copy, Clone)]
pub struct TextureRegion {
    pub level: u32,
    pub layer: u32,
    pub offset: [u32; 3],
    pub extent: [u32; 3],
    pub aspects: vk::ImageAspectFlags,
}
pub struct TextureRegionUpload<'a> {
    pub region: TextureRegion,
    pub bytes: &'a [u8],
}
struct Region {
    copy: vk::BufferImageCopy,
    size: u64,
    alignment: u64,
}
impl TextureRegion {
    fn prepare(self, s: &Surface) -> Result<Region, Error> {
        let info = s.0.info;
        if self.level >= info.levels
            || self.layer >= info.layers
            || self.extent.contains(&0)
            || self.aspects.as_raw().count_ones() != 1
            || !aspects(info.format).contains(self.aspects)
        {
            return Err(Error::Invalid("texture region subresource"));
        }
        let (bytes, w, h) = block_geometry(info.format, self.aspects)?;
        for (i, align) in [w, h, 1].into_iter().enumerate() {
            let limit = (info.extent[i] >> self.level).max(1);
            let off = self.offset[i];
            let len = self.extent[i];
            if off > i32::MAX as u32
                || off >= limit
                || len > limit - off
                || off % align != 0
                || (len % align != 0 && len != limit - off)
            {
                return Err(Error::Invalid(
                    "texture region bounds or compression alignment",
                ));
            }
        }
        let [x, y, z] = self.offset.map(|n| n as i32);
        let [width, height, depth] = self.extent;
        let size = u64::from(width.div_ceil(w))
            .checked_mul(u64::from(height.div_ceil(h)))
            .and_then(|n| n.checked_mul(depth.into()))
            .and_then(|n| n.checked_mul(bytes))
            .ok_or(Error::Invalid("texture region size overflow"))?;
        Ok(Region {
            size,
            alignment: bytes.max(4),
            copy: vk::BufferImageCopy::default()
                .image_offset(vk::Offset3D { x, y, z })
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth,
                })
                .image_subresource(
                    vk::ImageSubresourceLayers::default()
                        .aspect_mask(self.aspects)
                        .mip_level(self.level)
                        .base_array_layer(self.layer)
                        .layer_count(1),
                ),
        })
    }
}
pub(crate) struct TransferRegions {
    pub image: Surface,
    pub buffer: Span,
    pub read: bool,
    pub regions: Vec<vk::BufferImageCopy>,
}
impl TransferRegions {
    pub fn record(&self, cmd: vk::CommandBuffer) {
        let i = &self.image.0;
        i.barrier(
            cmd,
            false,
            vk::PipelineStageFlags2::COPY,
            if self.read {
                vk::AccessFlags2::TRANSFER_READ
            } else {
                vk::AccessFlags2::TRANSFER_WRITE
            },
        );
        unsafe {
            if self.read {
                i.ctx.vk.cmd_copy_image_to_buffer(
                    cmd,
                    i.handle,
                    vk::ImageLayout::GENERAL,
                    self.buffer.buffer.handle,
                    &self.regions,
                )
            } else {
                i.ctx.vk.cmd_copy_buffer_to_image(
                    cmd,
                    self.buffer.buffer.handle,
                    i.handle,
                    vk::ImageLayout::GENERAL,
                    &self.regions,
                )
            }
        }
    }
}
impl Recorder<'_> {
    pub fn upload_texture_regions(
        &mut self,
        image: &Surface,
        uploads: &[TextureRegionUpload<'_>],
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.ctx, &image.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if image.0.info.samples != 1
            || !image
                .0
                .info
                .usage
                .contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Invalid("image not uploadable"));
        }
        for u in uploads {
            let r = u.region.prepare(image)?;
            if u.bytes.len() as u64 != r.size {
                return Err(Error::Invalid("texture upload length"));
            }
            let buffer = self.uploads.capture(self.ctx, u.bytes)?;
            self.ops.push(Op::Regions(TransferRegions {
                image: image.clone(),
                regions: vec![r.copy.buffer_offset(buffer.offset)],
                read: false,
                buffer,
            }));
        }
        Ok(())
    }
}
impl Device {
    pub fn begin_read_texture_regions(
        &mut self,
        image: &Surface,
        regions: &[TextureRegion],
    ) -> Result<Readback, Error> {
        if !Arc::ptr_eq(self.context(), &image.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if image.0.info.samples != 1
            || regions.is_empty()
            || !image
                .0
                .info
                .usage
                .contains(vk::ImageUsageFlags::TRANSFER_SRC)
        {
            return Err(Error::Invalid("image not readable"));
        }
        let mut size = 0u64;
        let mut packed = 0u64;
        let mut copies = Vec::with_capacity(regions.len());
        let mut pieces = Vec::new();
        for &r in regions {
            let r = r.prepare(image)?;
            let aligned = size
                .checked_next_multiple_of(r.alignment)
                .ok_or(Error::Invalid("texture readback overflow"))?;
            size = aligned
                .checked_add(r.size)
                .ok_or(Error::Invalid("texture readback overflow"))?;
            copies.push(r.copy.buffer_offset(aligned));
            pieces.push((aligned, packed, r.size));
            packed += r.size;
        }
        let stage = Buffer::new(self.context(), packed, true)?;
        let dst = Span {
            buffer: stage.clone(),
            len: packed,
            offset: 0,
        };
        let src = if size == packed {
            dst.clone()
        } else {
            Span {
                buffer: Buffer::new(self.context(), size, false)?,
                len: size,
                offset: 0,
            }
        };
        let list = self.compile(|r| {
            r.ops.push(Op::Regions(TransferRegions {
                image: image.clone(),
                read: true,
                buffer: src.clone(),
                regions: copies,
            }));
            if size != packed {
                for (from, to, n) in pieces {
                    r.ops.push(Op::Copy {
                        src: src.slice(from, n),
                        dst: dst.slice(to, n),
                    })
                }
            }
            r.ops.push(Op::HostRead(dst));
            Ok(())
        })?;
        Ok(Readback {
            stage,
            ticket: self.submit(&[list])?,
        })
    }
}
