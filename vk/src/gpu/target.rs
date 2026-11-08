//! Color target for draws and readback.

use ash::vk;

use super::memory;
use crate::error::Error;

pub(super) const FRAME: u32 = 64;
pub(super) const COLOR_FORMAT: vk::Format = vk::Format::R8G8B8A8_UNORM;

pub(super) struct ColorTarget {
    pub(super) image: vk::Image,
    memory: vk::DeviceMemory,
    pub(super) view: vk::ImageView,
    pub(super) extent: vk::Extent2D,
    pub(super) layout: vk::ImageLayout,
}

impl ColorTarget {
    pub(super) fn create(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
    ) -> Result<Self, Error> {
        let extent = vk::Extent2D {
            width: FRAME,
            height: FRAME,
        };
        let info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(COLOR_FORMAT)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(1)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let image = unsafe { device.create_image(&info, None) }.map_err(image_err)?;
        let requirements = unsafe { device.get_image_memory_requirements(image) };
        let memory = match memory::allocate(
            device,
            props,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        ) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_image(image, None) };
                return Err(err);
            }
        };
        if let Err(result) = unsafe { device.bind_image_memory(image, memory, 0) } {
            unsafe {
                device.free_memory(memory, None);
                device.destroy_image(image, None);
            }
            eprintln!("vk bind image: {result:?}");
            return Err(Error::Memory);
        }
        let view = match view(
            device,
            image,
            COLOR_FORMAT,
            vk::ImageViewType::TYPE_2D,
            1,
            1,
        ) {
            Ok(view) => view,
            Err(err) => {
                unsafe {
                    device.free_memory(memory, None);
                    device.destroy_image(image, None);
                }
                return Err(err);
            }
        };
        Ok(Self {
            image,
            memory,
            view,
            extent,
            layout: vk::ImageLayout::UNDEFINED,
        })
    }

    pub(super) fn destroy(&self, device: &ash::Device) {
        unsafe {
            device.destroy_image_view(self.view, None);
            device.destroy_image(self.image, None);
            device.free_memory(self.memory, None);
        }
    }
}

pub(super) fn view(
    device: &ash::Device,
    image: vk::Image,
    format: vk::Format,
    view_type: vk::ImageViewType,
    levels: u32,
    layers: u32,
) -> Result<vk::ImageView, Error> {
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(view_type)
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: levels,
            base_array_layer: 0,
            layer_count: layers,
        });
    unsafe { device.create_image_view(&info, None) }.map_err(image_err)
}

fn image_err(result: vk::Result) -> Error {
    eprintln!("vk image: {result:?}");
    Error::Memory
}
