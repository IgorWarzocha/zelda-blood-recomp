use crate::{
    Error, PhysicalSlice, Recorder, Surface, TextureRegion, commands::Op, region::TransferRegions,
    texture::block_geometry,
};
use ash::vk;
use std::sync::Arc;
impl Recorder<'_> {
    fn buffer_region(
        &mut self,
        image: &Surface,
        region: TextureRegion,
        buffer: &PhysicalSlice,
        row_bytes: u64,
        image_bytes: u64,
        download: bool,
    ) -> Result<(), Error> {
        let i = &image.0;
        if i.astc.is_some() {
            if download {
                return Err(Error::Invalid(
                    "compressed read requires original ASTC backing",
                ));
            }
            return self.decode_astc_buffer(image, region, buffer, row_bytes, image_bytes);
        }
        if !Arc::ptr_eq(self.ctx, &i.ctx) {
            return Err(Error::WrongDevice);
        }
        let usage = if download {
            vk::ImageUsageFlags::TRANSFER_SRC
        } else {
            vk::ImageUsageFlags::TRANSFER_DST
        };
        if i.info.samples != 1 || !i.info.usage.contains(usage) {
            return Err(Error::Invalid("buffer/image copy usage"));
        }
        let mut r = region.prepare(image)?;
        let (block, w, h) = block_geometry(i.format, region.aspects)?;
        let [wide, high, deep] = region.extent;
        let rows = u64::from(high.div_ceil(h));
        let tight = u64::from(wide.div_ceil(w)) * block;
        let row = if row_bytes == 0 { tight } else { row_bytes };
        if row < tight || row % block != 0 {
            return Err(Error::Invalid("invalid texture copy row pitch"));
        }
        let dense = row
            .checked_mul(rows)
            .ok_or(Error::Invalid("image pitch overflow"))?;
        let pitch = if image_bytes == 0 { dense } else { image_bytes };
        if pitch < dense || pitch % row != 0 {
            return Err(Error::Invalid("invalid texture copy image pitch"));
        }
        let len = pitch
            .checked_mul(u64::from(deep - 1))
            .and_then(|n| n.checked_add(dense - row + tight))
            .ok_or(Error::Invalid("buffer/image copy footprint"))?;
        let source = buffer.slice(0, len)?;
        if source.span.offset % r.alignment != 0 {
            return Err(Error::Invalid("buffer/image offset alignment"));
        }
        if row != tight {
            r.copy.buffer_row_length = u32::try_from(row / block)
                .ok()
                .and_then(|n| n.checked_mul(w))
                .ok_or(Error::Invalid("Vulkan row length overflow"))?;
        }
        if pitch != dense {
            r.copy.buffer_image_height = u32::try_from(pitch / row)
                .ok()
                .and_then(|n| n.checked_mul(h))
                .ok_or(Error::Invalid("Vulkan image height overflow"))?;
        }
        if row == tight && pitch == dense {
            self.attach(&source, !download, download, download)?;
        } else {
            // GPU never accesses the row/slice padding. Do not transfer guest CPU ownership of those holes.
            for z in 0..u64::from(deep) {
                for y in 0..rows {
                    self.attach(
                        &source.slice(z * pitch + y * row, tight)?,
                        !download,
                        download,
                        download,
                    )?
                }
            }
        }
        r.copy.buffer_offset = source.span.offset;
        self.ops.push(Op::Regions(TransferRegions {
            image: image.clone(),
            buffer: source.span,
            read: download,
            regions: vec![r.copy],
        }));
        Ok(())
    }
    pub fn copy_buffer_to_texture(
        &mut self,
        src: &PhysicalSlice,
        dst: &Surface,
        region: TextureRegion,
        row_bytes: u64,
        image_bytes: u64,
    ) -> Result<(), Error> {
        self.buffer_region(dst, region, src, row_bytes, image_bytes, false)
    }
    pub fn copy_texture_to_buffer(
        &mut self,
        src: &Surface,
        region: TextureRegion,
        dst: &PhysicalSlice,
        row_bytes: u64,
        image_bytes: u64,
    ) -> Result<(), Error> {
        self.buffer_region(src, region, dst, row_bytes, image_bytes, true)
    }
    pub fn copy_texture(
        &mut self,
        src: &Surface,
        from: TextureRegion,
        dst: &Surface,
        to: TextureRegion,
    ) -> Result<(), Error> {
        if src.0.astc.is_some() || dst.0.astc.is_some() {
            return Err(Error::Invalid(
                "decoded image copy requires compressed backing",
            ));
        }
        if !Arc::ptr_eq(self.ctx, &src.0.ctx) || !Arc::ptr_eq(self.ctx, &dst.0.ctx) {
            return Err(Error::WrongDevice);
        }
        let a = from.prepare(src)?.copy;
        let b = to.prepare(dst)?.copy;
        if src.0.format != dst.0.format
            || src.0.info.samples != dst.0.info.samples
            || from.extent != to.extent
            || from.aspects != to.aspects
            || !src.0.info.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            || !dst.0.info.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Invalid("incompatible image copy"));
        }
        if Arc::ptr_eq(&src.0, &dst.0)
            && from.level == to.level
            && from.layer == to.layer
            && (0..3).all(|i| {
                from.offset[i] < to.offset[i] + to.extent[i]
                    && to.offset[i] < from.offset[i] + from.extent[i]
            })
        {
            return Err(Error::Invalid("overlapping image copy"));
        }
        self.ops.push(Op::CopyImage(ImageCopy {
            src: src.clone(),
            dst: dst.clone(),
            region: vk::ImageCopy::default()
                .src_offset(a.image_offset)
                .src_subresource(a.image_subresource)
                .dst_offset(b.image_offset)
                .dst_subresource(b.image_subresource)
                .extent(a.image_extent),
        }));
        Ok(())
    }
}
pub(crate) struct ImageCopy {
    pub src: Surface,
    pub dst: Surface,
    pub region: vk::ImageCopy,
}
impl ImageCopy {
    pub fn record(&self, cmd: vk::CommandBuffer) {
        self.src.0.barrier(
            cmd,
            false,
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_READ,
        );
        self.dst.0.barrier(
            cmd,
            false,
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_WRITE,
        );
        unsafe {
            self.src.0.ctx.vk.cmd_copy_image(
                cmd,
                self.src.0.handle,
                vk::ImageLayout::GENERAL,
                self.dst.0.handle,
                vk::ImageLayout::GENERAL,
                &[self.region],
            )
        }
    }
}
