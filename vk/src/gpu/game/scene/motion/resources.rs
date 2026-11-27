//! Private allocations. The scene owner retires all recorded work before drop.
use crate::Error;
use crate::gpu::memory::{DeviceAllocator, GpuAllocation, allocation_error};
use ash::vk;

pub(in crate::gpu::game::scene) struct Image {
    device: ash::Device,
    pub image: vk::Image,
    pub view: vk::ImageView,
    allocation: Option<GpuAllocation>,
    pub width: u32,
    pub height: u32,
    pub aspect: vk::ImageAspectFlags,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
}

impl Image {
    pub fn new(
        device: &ash::Device,
        allocator: &DeviceAllocator,
        width: u32,
        height: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        aspect: vk::ImageAspectFlags,
    ) -> Result<Self, Error> {
        let mut result = Self {
            device: device.clone(),
            image: vk::Image::null(),
            view: vk::ImageView::null(),
            allocation: None,
            width,
            height,
            aspect,
            format,
            usage: usage | vk::ImageUsageFlags::SAMPLED,
        };
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(format)
            .extent(vk::Extent3D {
                width,
                height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage | vk::ImageUsageFlags::SAMPLED)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        unsafe {
            result.image = device
                .create_image(&info, None)
                .map_err(|_| Error::Memory)?;
            result.allocation = Some(
                allocator
                    .bind_local_image(result.image)
                    .map_err(allocation_error)?,
            );
            result.view = source_view(device, result.image, format, aspect)?;
        }
        Ok(result)
    }

    pub fn sdk(&self) -> Result<fsr::sdk::SdkImage, Error> {
        unsafe {
            fsr::sdk::SdkImage::new(
                self.image,
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(self.format)
                    .extent(vk::Extent3D {
                        width: self.width,
                        height: self.height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(self.usage),
            )
        }
        .map_err(super::super::failure)
    }

    pub fn range(&self) -> vk::ImageSubresourceRange {
        vk::ImageSubresourceRange {
            aspect_mask: self.aspect,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        }
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_image_view(self.view, None);
            self.device.destroy_image(self.image, None);
        }
    }
}

pub(super) fn source_view(
    device: &ash::Device,
    image: vk::Image,
    format: vk::Format,
    aspect: vk::ImageAspectFlags,
) -> Result<vk::ImageView, Error> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: aspect,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    unsafe {
        device
            .create_image_view(&info, None)
            .map_err(|_| Error::Memory)
    }
}

pub(super) struct Sampler {
    device: ash::Device,
    pub handle: vk::Sampler,
}

impl Sampler {
    pub fn new(device: &ash::Device) -> Result<Self, Error> {
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(vk::Filter::LINEAR)
            .min_filter(vk::Filter::LINEAR)
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
            .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE);
        let handle = unsafe {
            device
                .create_sampler(&info, None)
                .map_err(|_| Error::Memory)?
        };
        Ok(Self {
            device: device.clone(),
            handle,
        })
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        unsafe {
            self.device.destroy_sampler(self.handle, None);
        }
    }
}
