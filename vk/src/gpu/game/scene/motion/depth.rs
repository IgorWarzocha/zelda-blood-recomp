//! Freeze depth at its owning draw, before later guest passes can overwrite it.
use super::{SLOTS, resources::Image, sync};
use crate::Error;
use ash::vk;

pub(super) struct DepthCaptures {
    images: Vec<Image>,
    initialized: [bool; SLOTS],
    ready: [bool; SLOTS],
}

impl DepthCaptures {
    pub fn new(
        device: &ash::Device,
        allocator: &crate::gpu::memory::DeviceAllocator,
        width: u32,
        height: u32,
        readback: bool,
    ) -> Result<Self, Error> {
        let mut images = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            images.push(Image::new(
                device,
                allocator,
                width,
                height,
                vk::Format::D32_SFLOAT,
                vk::ImageUsageFlags::TRANSFER_DST
                    | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                    | if readback {
                        vk::ImageUsageFlags::TRANSFER_SRC
                    } else {
                        vk::ImageUsageFlags::empty()
                    },
                vk::ImageAspectFlags::DEPTH,
            )?);
        }
        Ok(Self {
            images,
            initialized: [false; SLOTS],
            ready: [false; SLOTS],
        })
    }

    // The caller proves physical slot completion and guest-source copy visibility.
    pub fn capture(
        &mut self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        slot: usize,
        source: vk::Image,
    ) -> Result<(), Error> {
        if slot >= SLOTS || command == vk::CommandBuffer::null() || source == vk::Image::null() {
            return Err(Error::Unsupported);
        }
        let image = &self.images[slot];
        sync::begin(
            device,
            command,
            std::iter::once(image),
            !self.initialized[slot],
        );
        let layers = vk::ImageSubresourceLayers {
            aspect_mask: vk::ImageAspectFlags::DEPTH,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        };
        let copy = vk::ImageCopy::default()
            .src_subresource(layers)
            .dst_subresource(layers)
            .extent(vk::Extent3D {
                width: image.width,
                height: image.height,
                depth: 1,
            });
        unsafe {
            device.cmd_copy_image(
                command,
                source,
                vk::ImageLayout::GENERAL,
                image.image,
                vk::ImageLayout::GENERAL,
                &[copy],
            );
        }
        sync::publish(
            device,
            command,
            &[image],
            vk::PipelineStageFlags2::COPY,
            vk::AccessFlags2::TRANSFER_WRITE,
        );
        self.initialized[slot] = true;
        self.ready[slot] = true;
        Ok(())
    }

    pub fn captured(&self, slot: usize) -> Result<&Image, Error> {
        if slot >= SLOTS || !self.ready[slot] {
            return Err(Error::Phase);
        }
        Ok(&self.images[slot])
    }

    pub fn consume(&mut self, slot: usize) {
        self.ready[slot] = false;
    }

    pub fn image(&self, slot: usize) -> &Image {
        &self.images[slot]
    }
}
