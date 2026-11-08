//! Guest images allocated on the discrete device.

use ash::vk;

use super::memory;
use super::target;
use crate::error::Error;
use crate::image::{Image, ImageFlags, ImageKind};

pub(super) struct GuestImage {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl GuestImage {
    pub(super) fn create(
        device: &ash::Device,
        props: &vk::PhysicalDeviceMemoryProperties,
        image: &Image,
        view_2d: bool,
    ) -> Result<Self, Error> {
        let (image_type, extent, layers, flags) = shape(image, view_2d);
        let info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(image_type)
            .format(target::COLOR_FORMAT)
            .extent(extent)
            .mip_levels(image.levels.max(1))
            .array_layers(layers)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(
                vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
            )
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        let handle = unsafe { device.create_image(&info, None) }.map_err(guest_err)?;
        let requirements = unsafe { device.get_image_memory_requirements(handle) };
        let memory = match memory::allocate(
            device,
            props,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        ) {
            Ok(memory) => memory,
            Err(err) => {
                unsafe { device.destroy_image(handle, None) };
                return Err(err);
            }
        };
        if let Err(result) = unsafe { device.bind_image_memory(handle, memory, 0) } {
            unsafe {
                device.free_memory(memory, None);
                device.destroy_image(handle, None);
            }
            eprintln!("vk bind guest image: {result:?}");
            return Err(Error::Memory);
        }
        let view_type = view_kind(image_type, layers);
        let view = match target::view(
            device,
            handle,
            target::COLOR_FORMAT,
            view_type,
            image.levels.max(1),
            layers,
        ) {
            Ok(view) => view,
            Err(err) => {
                unsafe {
                    device.free_memory(memory, None);
                    device.destroy_image(handle, None);
                }
                return Err(err);
            }
        };
        Ok(Self {
            image: handle,
            memory,
            view,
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

fn shape(image: &Image, view_2d: bool) -> (vk::ImageType, vk::Extent3D, u32, vk::ImageCreateFlags) {
    let levels_depth = image.depth.max(1);
    match image.kind {
        ImageKind::D1 => (
            vk::ImageType::TYPE_1D,
            vk::Extent3D {
                width: levels_depth,
                height: 1,
                depth: 1,
            },
            image.layers.max(1),
            vk::ImageCreateFlags::empty(),
        ),
        ImageKind::D2 => (
            vk::ImageType::TYPE_2D,
            vk::Extent3D {
                width: 1,
                height: 1,
                depth: 1,
            },
            image.layers.max(1),
            vk::ImageCreateFlags::empty(),
        ),
        ImageKind::D3 => {
            let mut flags = vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE;
            if view_2d && image.flags.contains(ImageFlags::VIEW_2D) {
                flags |= vk::ImageCreateFlags::TYPE_2D_VIEW_COMPATIBLE_EXT;
            }
            (
                vk::ImageType::TYPE_3D,
                vk::Extent3D {
                    width: 1,
                    height: 1,
                    depth: levels_depth,
                },
                1,
                flags,
            )
        }
    }
}

fn view_kind(image_type: vk::ImageType, layers: u32) -> vk::ImageViewType {
    match image_type {
        vk::ImageType::TYPE_1D if layers > 1 => vk::ImageViewType::TYPE_1D_ARRAY,
        vk::ImageType::TYPE_1D => vk::ImageViewType::TYPE_1D,
        vk::ImageType::TYPE_3D => vk::ImageViewType::TYPE_3D,
        _ if layers > 1 => vk::ImageViewType::TYPE_2D_ARRAY,
        _ => vk::ImageViewType::TYPE_2D,
    }
}

fn guest_err(result: vk::Result) -> Error {
    eprintln!("vk guest image: {result:?}");
    Error::Memory
}
