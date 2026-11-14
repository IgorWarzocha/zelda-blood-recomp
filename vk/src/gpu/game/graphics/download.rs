use super::super::GameRenderer;
use super::super::buffer_pool::Kind;
use crate::Error;
use ash::vk;

mod batch;
mod samples;
pub use batch::{RecordedTextureReadback, TextureReadback, TextureReadbackTicket};

/// Tightly packed mip-zero pixels read from an actual GPU color image.
/// Only channel order is normalized; alpha and transfer encoding are retained.
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub source_format: vk::Format,
    pub srgb: bool,
    pub bytes: Vec<u8>,
}

/// Publish only the private copy. Its source remains a COPY reader in the
/// resource ledger, so later producers acquire that dependency when needed.
fn publish_readback(
    device: &ash::Device,
    command: vk::CommandBuffer,
    staging: vk::Buffer,
    size: u64,
) {
    let barrier = vk::BufferMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .buffer(staging)
        .offset(0)
        .size(size);
    unsafe {
        device.cmd_pipeline_barrier2(
            command,
            &vk::DependencyInfo::default().buffer_memory_barriers(&[barrier]),
        );
    }
}

impl GameRenderer {
    pub(in super::super) fn download_buffer_range(
        &mut self,
        id: u64,
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>, Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let buffer = self.buffers.get(&id).ok_or(Error::Missing)?;
        let end = offset
            .checked_add(size)
            .filter(|&end| end <= buffer.size)
            .ok_or(Error::Memory)?;
        usize::try_from(size).map_err(|_| Error::Memory)?;
        if size == 0 {
            return Ok(Vec::new());
        }

        // VkBufferCopy has exact byte coverage, including allocation tails.
        let copy_start = offset;
        let copy_size = end - offset;
        usize::try_from(copy_size).map_err(|_| Error::Memory)?;
        let source = buffer.buffer;
        let staging = self.pooled_buffer(Kind::Readback, copy_size)?;
        let result = (|| {
            let command = self.begin_graphics()?;
            self.order_accesses(
                command,
                vec![self.buffer_range_access(
                    id,
                    copy_start,
                    copy_size,
                    vk::PipelineStageFlags2::COPY,
                    false,
                )],
            );
            let region = vk::BufferCopy::default()
                .src_offset(copy_start)
                .dst_offset(0)
                .size(copy_size);
            unsafe {
                self.logical
                    .device
                    .cmd_copy_buffer(command, source, staging.buffer, &[region])
            };
            publish_readback(&self.logical.device, command, staging.buffer, copy_size);
            self.finish_graphics()?;
            self.note_buffer_ranges([(id, offset, size)])?;
            self.wait_last_submission()?;
            staging.bytes_range(&self.logical.device, offset - copy_start, size)
        })();
        // An error can leave the copy recorded but not submitted. Retain by
        // its real recording/submitted owner, not merely by fault status.
        self.defer_buffer_recycle(Kind::Readback, staging);
        result
    }

    pub fn download_rgba8(&mut self, id: u64) -> Result<RgbaImage, Error> {
        let image = self.graphics.images.get(&id).ok_or(Error::Missing)?;
        if image.aspect != vk::ImageAspectFlags::COLOR
            || image.layers != 1
            || image.extent.depth != 1
        {
            return Err(Error::Unsupported);
        }
        let format = image.format;
        let (bgra, srgb) = match format {
            vk::Format::R8G8B8A8_UNORM => (false, false),
            vk::Format::R8G8B8A8_SRGB => (false, true),
            vk::Format::B8G8R8A8_UNORM => (true, false),
            vk::Format::B8G8R8A8_SRGB => (true, true),
            _ => {
                return Err(Error::ReadbackFormat {
                    format: format.as_raw(),
                });
            }
        };
        let (width, height) = (image.extent.width, image.extent.height);
        let expected = u64::from(width)
            .checked_mul(u64::from(height))
            .and_then(|n| n.checked_mul(4))
            .ok_or(Error::Memory)?;
        let mut bytes = self.download_texture(id, 0, 0)?;
        if u64::try_from(bytes.len()).map_err(|_| Error::Memory)? != expected {
            return Err(Error::Memory);
        }
        if bgra {
            for pixel in bytes.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        Ok(RgbaImage {
            width,
            height,
            source_format: format,
            srgb,
            bytes,
        })
    }
    /// Returns tightly packed guest-format texels after a physical GPU fence.
    /// The NVN layer owns tiling them back into guest texture storage.
    pub fn download_texture(&mut self, id: u64, level: u32, layer: u32) -> Result<Vec<u8>, Error> {
        let aspect = self.graphics.images.get(&id).ok_or(Error::Missing)?.aspect;
        self.download_texture_aspect(id, level, layer, aspect)
    }

    pub fn download_texture_aspect(
        &mut self,
        id: u64,
        level: u32,
        layer: u32,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Vec<u8>, Error> {
        self.download_textures(&[TextureReadback {
            image: id,
            level,
            layer,
            aspect,
        }])?
        .pop()
        .ok_or(Error::Missing)
    }
}
