use super::super::super::super::buffer::Buffer;
use super::super::super::buffer_pool::Kind;
use super::super::super::submission::{Completed, DeviceLifetime, Submitted};
use super::super::super::{Recorded, SubmittedBatch};
use super::super::{texture, upload};
use super::GameRenderer;
use crate::Error;
use ash::vk;
use std::sync::{Arc, Mutex};

struct ReadbackStorage {
    buffer: Mutex<Option<Buffer>>,
    lifetime: Arc<DeviceLifetime>,
}
impl Drop for ReadbackStorage {
    fn drop(&mut self) {
        if let Some(buffer) = self
            .buffer
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            // Keep the completion owner's Arc and every CPU ticket out of the
            // cache until their final drop, just like buffer snapshots.
            self.lifetime.recycle_buffer(Kind::Readback, buffer);
        }
    }
}

/// Owns its staging allocation independently of the recording renderer.
/// Reading requires real timeline evidence; dropping early cannot free DMA.
pub struct TextureReadbackTicket {
    storage: Arc<ReadbackStorage>,
    submitted: Submitted,
    ranges: Vec<(u64, u64)>,
}

/// A queued copy owns storage, but has no hardware token until flush succeeds.
pub struct RecordedTextureReadback {
    storage: Arc<ReadbackStorage>,
    recorded: Recorded,
    ranges: Vec<(u64, u64)>,
}
impl RecordedTextureReadback {
    pub fn recorded(&self) -> Recorded {
        self.recorded
    }
}
impl SubmittedBatch {
    pub fn bind_readback(
        self,
        recorded: RecordedTextureReadback,
    ) -> Result<TextureReadbackTicket, Error> {
        if !self.covers(recorded.recorded) {
            return Err(Error::Phase);
        }
        Ok(TextureReadbackTicket {
            storage: recorded.storage,
            submitted: self.submitted(),
            ranges: recorded.ranges,
        })
    }
}
impl TextureReadbackTicket {
    pub fn submitted(&self) -> Submitted {
        self.submitted
    }
    /// Exact copied payload in native format, excluding staging padding.
    /// This describes the recording, not physical completion or CPU visibility.
    pub fn byte_len(&self) -> u64 {
        self.ranges.iter().map(|r| r.1).sum()
    }
    pub fn read(&self, completed: &Completed) -> Result<Vec<Vec<u8>>, Error> {
        self.with_ranges(completed, |ranges| {
            ranges.iter().map(|bytes| bytes.to_vec()).collect()
        })
    }

    /// Borrow the exact native aspect streams, in request order, after
    /// physical completion and fault validation. The staging owner and its
    /// mapping remain live through the callback; no slice can escape it.
    pub fn with_ranges<R>(
        &self,
        completed: &Completed,
        read: impl FnOnce(&[&[u8]]) -> R,
    ) -> Result<R, Error> {
        if !completed.covers(self.submitted) {
            return Err(Error::Phase);
        }
        self.storage.lifetime.check_device_faults()?;
        let buffer = self.storage.buffer.lock().map_err(|_| Error::Device)?;
        let buffer = buffer.as_ref().ok_or(Error::Missing)?;
        buffer
            .with_mapped_bytes_range(
                &self.storage.lifetime.logical.device,
                0,
                buffer.size,
                |bytes| {
                    let ranges = self
                        .ranges
                        .iter()
                        .map(|&(offset, size)| {
                            let start = usize::try_from(offset).map_err(|_| Error::Memory)?;
                            let len = usize::try_from(size).map_err(|_| Error::Memory)?;
                            let end = start.checked_add(len).ok_or(Error::Memory)?;
                            bytes.get(start..end).ok_or(Error::Memory)
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(read(&ranges))
                },
            )
            .and_then(|mapped| mapped)
            .map_err(|error| {
                self.storage
                    .lifetime
                    .faulted
                    .store(true, std::sync::atomic::Ordering::Release);
                error
            })
    }
    pub fn finish(self, completed: Completed) -> Result<Vec<Vec<u8>>, Error> {
        self.read(&completed)
    }
}

/// One complete mip/layer aspect, returned in its actual guest storage format.
#[derive(Clone, Copy, Debug)]
pub struct TextureReadback {
    pub image: u64,
    pub level: u32,
    pub layer: u32,
    pub aspect: vk::ImageAspectFlags,
}

struct Copy {
    image: vk::Image,
    region: vk::BufferImageCopy,
    size: u64,
}

impl GameRenderer {
    /// Reads tightly packed guest-format bytes in request order. Every copy
    /// physically finishes in one submission/fence before any bytes are read.
    /// All requests are validated before allocating staging or recording work.
    pub fn download_textures(
        &mut self,
        requests: &[TextureReadback],
    ) -> Result<Vec<Vec<u8>>, Error> {
        if requests.is_empty() {
            return Ok(Vec::new());
        }
        let ticket = self.queue_texture_readbacks(requests)?;
        let completed = self.wait_submitted(ticket.submitted())?;
        ticket.read(&completed)
    }

    pub fn queue_texture_readbacks(
        &mut self,
        requests: &[TextureReadback],
    ) -> Result<TextureReadbackTicket, Error> {
        let recorded = self.record_texture_readbacks(requests)?;
        self.flush_recorded("texture-readback-ticket")?
            .ok_or(Error::Phase)?
            .bind_readback(recorded)
    }

    pub fn record_texture_readbacks(
        &mut self,
        requests: &[TextureReadback],
    ) -> Result<RecordedTextureReadback, Error> {
        if requests.is_empty() {
            return Err(Error::Memory);
        }
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut copies = Vec::new();
        copies
            .try_reserve_exact(requests.len())
            .map_err(|_| Error::Memory)?;
        let mut total = 0u64;
        for request in requests {
            let image = self
                .graphics
                .images
                .get(&request.image)
                .ok_or(Error::Missing)?;
            let aspect = request.aspect;
            if image.samples != vk::SampleCountFlags::TYPE_1
                || aspect.as_raw().count_ones() != 1
                || !image.aspect.contains(aspect)
                || image.aspect != texture::aspect(image.format)
                || !image.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
            {
                return Err(Error::Unsupported);
            }
            // aspect_block's stencil geometry is generic; require a known
            // stencil format rather than interpreting an unknown format as S8.
            if aspect == vk::ImageAspectFlags::STENCIL
                && !matches!(
                    image.format,
                    vk::Format::S8_UINT
                        | vk::Format::D16_UNORM_S8_UINT
                        | vk::Format::D24_UNORM_S8_UINT
                        | vk::Format::D32_SFLOAT_S8_UINT
                )
            {
                return Err(Error::Unsupported);
            }
            if request.level >= image.levels
                || request.layer >= image.layers
                || image.extent.width == 0
                || image.extent.height == 0
                || image.extent.depth == 0
            {
                return Err(Error::Memory);
            }
            match image.kind {
                vk::ImageType::TYPE_1D if image.extent.height == 1 && image.extent.depth == 1 => {}
                vk::ImageType::TYPE_2D if image.extent.depth == 1 => {}
                vk::ImageType::TYPE_3D if image.layers == 1 => {}
                _ => return Err(Error::Unsupported),
            }
            let index = u64::from(request.layer)
                .checked_mul(u64::from(image.levels))
                .and_then(|n| n.checked_add(u64::from(request.level)))
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(Error::Memory)?;
            if !image
                .initialized
                .get(index)
                .ok_or(Error::Memory)?
                .contains(aspect)
            {
                return Err(Error::Missing);
            }
            let mip = |dimension: u32| {
                dimension
                    .checked_shr(request.level)
                    .map(|n| n.max(1))
                    .ok_or(Error::Memory)
            };
            let extent = vk::Extent3D {
                width: mip(image.extent.width)?,
                height: mip(image.extent.height)?,
                depth: mip(image.extent.depth)?,
            };
            let (bw, bh, bytes) = upload::aspect_block(image.format, aspect)?;
            if bw == 0 || bh == 0 || !bytes.is_power_of_two() {
                return Err(Error::Unsupported);
            }
            let size = u64::from(extent.width.div_ceil(bw))
                .checked_mul(u64::from(extent.height.div_ceil(bh)))
                .and_then(|n| n.checked_mul(u64::from(extent.depth)))
                .and_then(|n| n.checked_mul(u64::from(bytes)))
                .ok_or(Error::Memory)?;
            // Supported storage blocks have power-of-two byte sizes. Satisfy
            // both texel-block and four-byte buffer-image-copy alignment.
            let alignment = u64::from(bytes.max(4));
            let offset = total.checked_add(alignment - 1).ok_or(Error::Memory)? & !(alignment - 1);
            total = offset.checked_add(size).ok_or(Error::Memory)?;
            isize::try_from(total).map_err(|_| Error::Memory)?;
            copies.push(Copy {
                image: image.handle,
                size,
                region: vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_extent(extent)
                    .image_subresource(
                        vk::ImageSubresourceLayers::default()
                            .aspect_mask(aspect)
                            .mip_level(request.level)
                            .base_array_layer(request.layer)
                            .layer_count(1),
                    ),
            });
        }

        // Vulkan 1.3 is required by this renderer. Bound the complete aligned
        // cover before creating any buffer, not just each individual image.
        if total > self.logical.max_readback_size {
            return Err(Error::Memory);
        }
        let staging = self.pooled_buffer(Kind::Readback, total)?;
        let result = (|| {
            let buffer = self.transfer_recording_command()?;
            let accesses = requests
                .iter()
                .map(|request| {
                    self.texture_access(request.image, vk::PipelineStageFlags2::COPY, false)
                })
                .collect();
            self.order_accesses(buffer, accesses);
            for copy in &copies {
                unsafe {
                    self.logical.device.cmd_copy_image_to_buffer(
                        buffer,
                        copy.image,
                        vk::ImageLayout::GENERAL,
                        staging.buffer,
                        std::slice::from_ref(&copy.region),
                    )
                };
            }
            super::publish_readback(&self.logical.device, buffer, staging.buffer, total);
            self.finish_graphics()?;
            self.recorded().ok_or(Error::Phase)
        })();
        let storage = Arc::new(ReadbackStorage {
            buffer: Mutex::new(Some(staging)),
            lifetime: self.lifetime.clone(),
        });
        let retained = storage.clone();
        self.defer_release(move |_| drop(retained));
        let recorded = result?;
        Ok(RecordedTextureReadback {
            storage,
            recorded,
            ranges: copies
                .iter()
                .map(|copy| (copy.region.buffer_offset, copy.size))
                .collect(),
        })
    }
}
