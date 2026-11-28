use crate::{
    Device, Error, Readback, Recorder, Surface,
    allocation::Span,
    commands::Op,
    texture::{aspects, block_geometry},
};
use ash::vk;
use std::{ops::Range, sync::Arc};
#[derive(Copy, Clone, Eq, PartialEq, Hash)]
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
pub(crate) struct Region {
    pub copy: vk::BufferImageCopy,
    pub size: u64,
    pub alignment: u64,
}
impl TextureRegion {
    pub(crate) fn prepare(self, s: &Surface) -> Result<Region, Error> {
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
#[derive(Clone)]
pub(crate) struct TransferRegions {
    pub image: Surface,
    pub buffer: Span,
    /// Exact relative buffer runs. Empty means the full contiguous span.
    pub ranges: Vec<Range<u64>>,
    pub read: bool,
    pub regions: Vec<vk::BufferImageCopy>,
}
impl TransferRegions {
    pub fn buffer_spans(&self, mut visit: impl FnMut(&Span)) {
        if self.ranges.is_empty() {
            visit(&self.buffer);
        } else {
            let mut span = self.buffer.clone();
            for range in &self.ranges {
                span.offset = self.buffer.offset + range.start;
                span.len = range.end - range.start;
                visit(&span);
            }
        }
    }

    /// Callers build runs in byte order while qualifying the copy. Adjacent
    /// rows/slices share one hazard span, with padding left unclaimed.
    pub fn push_run(runs: &mut Vec<Range<u64>>, start: u64, end: u64) {
        if let Some(last) = runs.last_mut()
            && last.end == start
        {
            last.end = end;
        } else {
            runs.push(start..end);
        }
    }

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
        if image.0.astc.is_some() {
            return self.decode_astc_regions(image, uploads);
        }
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
                ranges: Vec::new(),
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
        self.read_sources(
            regions
                .iter()
                .map(|r| crate::resource_read::Source::Texture(image, *r)),
        )
    }
}
