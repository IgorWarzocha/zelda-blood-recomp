use crate::{
    Error,
    allocation::{self, Span},
    context::Context,
};
use ash::vk;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub enum ColourFormat {
    Rgba8,
    B10G11R11,
}
impl ColourFormat {
    fn native(self) -> vk::Format {
        match self {
            Self::Rgba8 => vk::Format::R8G8B8A8_UNORM,
            Self::B10G11R11 => vk::Format::B10G11R11_UFLOAT_PACK32,
        }
    }
}

#[derive(Clone)]
pub struct Surface(pub(crate) Arc<Image>);
pub(crate) struct Image {
    pub ctx: Arc<Context>,
    pub handle: vk::Image,
    memory: vk::DeviceMemory,
    pub extent: vk::Extent3D,
    pub format: vk::Format,
    pub bytes: u64,
}

impl Image {
    pub fn new(
        ctx: &Arc<Context>,
        width: u32,
        height: u32,
        format: ColourFormat,
    ) -> Result<Surface, Error> {
        let bytes = u64::from(width)
            .checked_mul(height.into())
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n > 0)
            .ok_or(Error::Invalid("empty or oversized surface"))?;
        let usage = vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST
            | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        let tiling = vk::ImageTiling::OPTIMAL;
        let kind = vk::ImageType::TYPE_2D;
        let limits = unsafe {
            ctx.instance.get_physical_device_image_format_properties(
                ctx.physical,
                format.native(),
                kind,
                tiling,
                usage,
                vk::ImageCreateFlags::empty(),
            )
        }?;
        if width > limits.max_extent.width || height > limits.max_extent.height {
            return Err(Error::Invalid("unsupported surface extent"));
        }
        let extent = vk::Extent3D {
            width,
            height,
            depth: 1,
        };
        let info = vk::ImageCreateInfo::default()
            .image_type(kind)
            .format(format.native())
            .tiling(tiling)
            .extent(extent)
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let handle = unsafe { ctx.vk.create_image(&info, None) }?;
        let r = unsafe { ctx.vk.get_image_memory_requirements(handle) };
        let memory =
            match allocation::allocate(ctx, r, vk::MemoryPropertyFlags::DEVICE_LOCAL, false) {
                Ok(memory) => memory,
                Err(e) => {
                    unsafe { ctx.vk.destroy_image(handle, None) };
                    return Err(e);
                }
            };
        if let Err(e) = unsafe { ctx.vk.bind_image_memory(handle, memory, 0) } {
            unsafe {
                ctx.vk.destroy_image(handle, None);
                ctx.vk.free_memory(memory, None)
            };
            return Err(e.into());
        }
        Ok(Surface(Arc::new(Self {
            ctx: ctx.clone(),
            handle,
            memory,
            extent,
            format: format.native(),
            bytes,
        })))
    }
}
impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.ctx.vk.destroy_image(self.handle, None);
            self.ctx.vk.free_memory(self.memory, None)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transfer {
    Initialise,
    Write,
    Read,
}

pub(crate) struct ImageCopy {
    pub surface: Surface,
    pub buffer: Span,
    pub transfer: Transfer,
}
impl ImageCopy {
    pub fn record(&self, cmd: vk::CommandBuffer, previous: Option<Transfer>) {
        let image = &self.surface.0;
        let ctx = &image.ctx;
        let transfer = vk::PipelineStageFlags2::ALL_TRANSFER;
        let read = vk::AccessFlags2::TRANSFER_READ;
        let write = vk::AccessFlags2::TRANSFER_WRITE;
        let layout = vk::ImageLayout::GENERAL;
        let first = self.transfer == Transfer::Initialise;
        let to_buffer = self.transfer == Transfer::Read;
        if !to_buffer || previous != Some(Transfer::Read) {
            let range = vk::ImageSubresourceRange::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .level_count(1)
                .layer_count(1);
            let barrier = [vk::ImageMemoryBarrier2::default()
                .image(image.handle)
                .subresource_range(range)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .old_layout(if first {
                    vk::ImageLayout::UNDEFINED
                } else {
                    layout
                })
                .new_layout(layout)
                .src_stage_mask(if first {
                    vk::PipelineStageFlags2::NONE
                } else {
                    transfer
                })
                .src_access_mask(if first {
                    vk::AccessFlags2::NONE
                } else {
                    read | write
                })
                .dst_stage_mask(transfer)
                .dst_access_mask(if to_buffer { read } else { write })];
            unsafe {
                ctx.vk.cmd_pipeline_barrier2(
                    cmd,
                    &vk::DependencyInfo::default().image_memory_barriers(&barrier),
                )
            }
        }
        let region = [vk::BufferImageCopy::default()
            .buffer_offset(self.buffer.offset)
            .image_extent(image.extent)
            .image_subresource(
                vk::ImageSubresourceLayers::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .layer_count(1),
            )];
        unsafe {
            if to_buffer {
                ctx.vk.cmd_copy_image_to_buffer(
                    cmd,
                    image.handle,
                    layout,
                    self.buffer.buffer.handle,
                    &region,
                )
            } else {
                ctx.vk.cmd_copy_buffer_to_image(
                    cmd,
                    self.buffer.buffer.handle,
                    image.handle,
                    layout,
                    &region,
                )
            }
        }
    }
}
