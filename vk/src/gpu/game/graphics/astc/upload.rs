use super::resources::{Resources, Source};
use crate::{
    Error,
    gpu::game::{GameRenderer, graphics::TextureUpload},
};
use ash::vk;

// Both decoded output and compressed scratch are bounded independently of mip size.
const CHUNK_BYTES: u64 = 32 * 1024 * 1024;

pub(super) struct Chunk {
    pub(super) source: u64,
    pub(super) input: u64,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) copy: vk::BufferImageCopy,
}

impl GameRenderer {
    /// Decode tight ASTC blocks directly on the GPU; bytes remain compressed in
    /// the caller's guest shadow. No compressed re-encoding or CPU readback.
    pub fn upload_astc_texture(
        &mut self,
        id: u64,
        block_extent: [u32; 2],
        srgb: bool,
        uploads: &[TextureUpload<'_>],
    ) -> Result<(), Error> {
        self.upload_astc_source(id, block_extent, srgb, uploads, None)
    }

    /// Consume tight ASTC blocks already resident in a GPU buffer. Upload byte
    /// slices are empty; region geometry supplies each concatenated byte count.
    pub fn upload_astc_texture_buffer(
        &mut self,
        id: u64,
        block_extent: [u32; 2],
        srgb: bool,
        uploads: &[TextureUpload<'_>],
        buffer: u64,
        offset: u64,
    ) -> Result<(), Error> {
        self.upload_astc_source(id, block_extent, srgb, uploads, Some((buffer, offset)))
    }

    fn upload_astc_source(
        &mut self,
        id: u64,
        block_extent: [u32; 2],
        srgb: bool,
        uploads: &[TextureUpload<'_>],
        resident: Option<(u64, u64)>,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let [bw, bh] = block_extent;
        if !matches!(
            (bw, bh),
            (4, 4)
                | (5, 4)
                | (5, 5)
                | (6, 5)
                | (6, 6)
                | (8, 5)
                | (8, 6)
                | (8, 8)
                | (10, 5)
                | (10, 6)
                | (10, 8)
                | (10, 10)
                | (12, 10)
                | (12, 12)
        ) {
            return Err(Error::Unsupported);
        }
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        let expected_format = if srgb {
            vk::Format::R8G8B8A8_SRGB
        } else {
            vk::Format::R8G8B8A8_UNORM
        };
        if image.format != expected_format
            || image.aspect != vk::ImageAspectFlags::COLOR
            || !image.usage.contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Unsupported);
        }

        // Validate every upload before allocating or recording anything. A strip
        // contains whole block rows from exactly one depth slice. Its last row
        // can be short, so edge mips are decoded with their real pixel height.
        let mut chunks = Vec::new();
        let mut source_size = 0u64;
        let mut full = Vec::new();
        let mut cap_input = 0;
        let mut cap_output = 0;
        for upload in uploads {
            if upload.level >= image.levels || upload.layer >= image.layers {
                return Err(Error::Memory);
            }
            let mip = vk::Extent3D {
                width: (image.extent.width >> upload.level).max(1),
                height: (image.extent.height >> upload.level).max(1),
                depth: (image.extent.depth >> upload.level).max(1),
            };
            let o = upload.offset;
            let e = upload.extent;
            if o.x < 0
                || o.y < 0
                || o.z < 0
                || e.width == 0
                || e.height == 0
                || e.depth == 0
                || (o.x as u32)
                    .checked_add(e.width)
                    .is_none_or(|v| v > mip.width)
                || (o.y as u32)
                    .checked_add(e.height)
                    .is_none_or(|v| v > mip.height)
                || (o.z as u32)
                    .checked_add(e.depth)
                    .is_none_or(|v| v > mip.depth)
                || o.x as u32 % bw != 0
                || o.y as u32 % bh != 0
                || (e.width % bw != 0 && o.x as u32 + e.width != mip.width)
                || (e.height % bh != 0 && o.y as u32 + e.height != mip.height)
            {
                return Err(Error::Memory);
            }
            let bx = e.width.div_ceil(bw);
            let by = e.height.div_ceil(bh);
            let input_row = u64::from(bx) * 16;
            let output_row = u64::from(e.width) * 4;
            let slice = input_row.checked_mul(u64::from(by)).ok_or(Error::Memory)?;
            let bytes = slice.checked_mul(u64::from(e.depth)).ok_or(Error::Memory)?;
            let source_end = source_size.checked_add(bytes).ok_or(Error::Memory)?;
            if resident.is_none() && upload.bytes.len() as u64 != bytes {
                return Err(Error::Memory);
            }
            // Vulkan guarantees at least 65535 workgroups on each dispatch axis.
            let bpw = if bw * bh <= 64 { 64 / (bw * bh) } else { 1 };
            let rows = (CHUNK_BYTES / (output_row * u64::from(bh)))
                .min(CHUNK_BYTES / input_row)
                .min(65535);
            if rows == 0 || bx.div_ceil(bpw) > 65535 {
                return Err(Error::Unsupported);
            }
            let rows = rows as u32;
            for z in 0..e.depth {
                let mut y = 0;
                while y < by {
                    let block_rows = rows.min(by - y);
                    let height = (block_rows * bh).min(e.height - y * bh);
                    let input = input_row * u64::from(block_rows);
                    let output = output_row * u64::from(height);
                    cap_input = cap_input.max(input);
                    cap_output = cap_output.max(output);
                    chunks.push(Chunk {
                        source: source_size + slice * u64::from(z) + input_row * u64::from(y),
                        input,
                        width: e.width,
                        height,
                        copy: vk::BufferImageCopy::default()
                            .image_subresource(
                                vk::ImageSubresourceLayers::default()
                                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                                    .mip_level(upload.level)
                                    .base_array_layer(upload.layer)
                                    .layer_count(1),
                            )
                            .image_offset(vk::Offset3D {
                                x: o.x,
                                y: o.y + (y * bh) as i32,
                                z: o.z + z as i32,
                            })
                            .image_extent(vk::Extent3D {
                                width: e.width,
                                height,
                                depth: 1,
                            }),
                    });
                    y += block_rows;
                }
            }
            source_size = source_end;
            if o == vk::Offset3D::default() && e == mip {
                full.push((upload.layer * image.levels + upload.level) as usize);
            }
        }
        if chunks.is_empty() {
            return Ok(());
        }
        let direct = if let Some((buffer, offset)) = resident {
            let source = self.buffers.get(&buffer).ok_or(Error::Missing)?;
            if offset % 4 != 0
                || offset
                    .checked_add(source_size)
                    .is_none_or(|end| end > source.size)
            {
                return Err(Error::Memory);
            }
            Source::direct(source, offset, source_size, &self.adapter.limits)
        } else {
            None
        };
        let device = self.logical.device.clone();
        self.graphics.astc.prepare(
            &device,
            &self.logical.pipeline_cache,
            super::super::DeviceComputeCapture::new(
                self.logical.pipeline_capture.as_ref(),
                None,
                "vk.astc_decode",
            ),
        )?;
        let cached = if resident.is_some() {
            self.graphics.astc.workspace.take()
        } else {
            None
        };
        let input = direct.is_none().then_some(cap_input);
        let reused = cached
            .as_ref()
            .is_some_and(|old| old.fits(input, cap_output));
        let mut resources = match cached {
            Some(old) if reused => old,
            old => {
                if let Some(old) = old {
                    cap_input = cap_input.max(old.input_capacity());
                    cap_output = cap_output.max(old.pixels.size);
                    self.retire_astc_resources(old);
                }
                if resident.is_some() {
                    cap_input = cap_input.next_power_of_two();
                    cap_output = cap_output.next_power_of_two();
                }
                Resources::create(
                    &device,
                    &self.logical.allocator,
                    direct.is_none().then_some(cap_input),
                    cap_output,
                    resident.is_none().then_some(uploads),
                    source_size,
                )?
            }
        };
        let result = self.record_astc_upload(
            id,
            block_extent,
            srgb,
            &chunks,
            resident,
            source_size,
            direct,
            &mut resources,
        );
        if result.is_ok() && resident.is_some() {
            resources.tables_ready = true;
            self.graphics.astc.stats.workspace(&resources, reused);
            // The dependency ledger orders each source/scratch/image use across
            // submissions; descriptor reuse does not imply source completion.
            self.graphics.astc.workspace = Some(resources);
        } else {
            // CPU source staging and failed recordings still retire through
            // physical completion, never at the recording boundary.
            self.retire_astc_resources(resources);
        }
        result?;
        self.note_texture_write(id)?;
        for index in full {
            self.graphics
                .images
                .get_mut(&id)
                .ok_or(Error::Missing)?
                .initialized[index] |= vk::ImageAspectFlags::COLOR;
        }
        Ok(())
    }
}
