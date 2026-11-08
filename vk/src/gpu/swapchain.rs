//! Swapchain on the discrete RADV device.

use ash::vk;

use super::instance::Loaded;
use super::logical::Logical;
use crate::error::Error;

pub(super) struct Swapchain {
    pub(super) handle: vk::SwapchainKHR,
    pub(super) format: vk::Format,
    pub(super) extent: vk::Extent2D,
    pub(super) images: Vec<vk::Image>,
    pub(super) usage: vk::ImageUsageFlags,
}

impl Swapchain {
    pub(super) fn create(
        loaded: &Loaded,
        logical: &Logical,
        physical: vk::PhysicalDevice,
        surface: vk::SurfaceKHR,
    ) -> Result<Self, Error> {
        let caps = unsafe {
            loaded
                .surface
                .get_physical_device_surface_capabilities(physical, surface)
        }
        .map_err(swap_err)?;
        let formats = unsafe {
            loaded
                .surface
                .get_physical_device_surface_formats(physical, surface)
        }
        .map_err(swap_err)?;
        let modes = unsafe {
            loaded
                .surface
                .get_physical_device_surface_present_modes(physical, surface)
        }
        .map_err(swap_err)?;
        let (format, color_space) = choose_format(&formats).ok_or(Error::Surface)?;
        let extent = choose_extent(&caps);
        if extent.width == 0 || extent.height == 0 {
            return Err(Error::Surface);
        }
        let usage = usage(&caps);
        let mut count = caps.min_image_count.max(2);
        if caps.max_image_count > 0 {
            count = count.min(caps.max_image_count);
        }
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(count)
            .image_format(format)
            .image_color_space(color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(caps.current_transform)
            .composite_alpha(composite(caps.supported_composite_alpha))
            .present_mode(present_mode(&modes))
            .clipped(true);
        let handle =
            unsafe { logical.swapchain.create_swapchain(&info, None) }.map_err(swap_err)?;
        let images = match unsafe { logical.swapchain.get_swapchain_images(handle) } {
            Ok(images) => images,
            Err(result) => {
                unsafe { logical.swapchain.destroy_swapchain(handle, None) };
                eprintln!("vk swapchain images: {result:?}");
                return Err(Error::Surface);
            }
        };
        Ok(Self {
            handle,
            format,
            extent,
            images,
            usage,
        })
    }

    pub(super) fn destroy(&self, logical: &Logical) {
        unsafe { logical.swapchain.destroy_swapchain(self.handle, None) };
    }
}

fn choose_format(formats: &[vk::SurfaceFormatKHR]) -> Option<(vk::Format, vk::ColorSpaceKHR)> {
    let preferred = [vk::Format::R8G8B8A8_UNORM, vk::Format::B8G8R8A8_UNORM];
    for format in preferred {
        if let Some(found) = formats.iter().find(|surface| surface.format == format) {
            return Some((found.format, found.color_space));
        }
    }
    formats
        .first()
        .map(|surface| (surface.format, surface.color_space))
}

fn choose_extent(caps: &vk::SurfaceCapabilitiesKHR) -> vk::Extent2D {
    if caps.current_extent.width != u32::MAX {
        return caps.current_extent;
    }
    vk::Extent2D {
        width: super::target::FRAME.clamp(caps.min_image_extent.width, caps.max_image_extent.width),
        height: super::target::FRAME
            .clamp(caps.min_image_extent.height, caps.max_image_extent.height),
    }
}

fn usage(caps: &vk::SurfaceCapabilitiesKHR) -> vk::ImageUsageFlags {
    let supported = caps.supported_usage_flags;
    let mut usage = vk::ImageUsageFlags::COLOR_ATTACHMENT;
    if supported.contains(vk::ImageUsageFlags::TRANSFER_DST) {
        usage |= vk::ImageUsageFlags::TRANSFER_DST;
    }
    usage
}

fn composite(flags: vk::CompositeAlphaFlagsKHR) -> vk::CompositeAlphaFlagsKHR {
    [
        vk::CompositeAlphaFlagsKHR::OPAQUE,
        vk::CompositeAlphaFlagsKHR::INHERIT,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
    ]
    .into_iter()
    .find(|flag| flags.contains(*flag))
    .unwrap_or(vk::CompositeAlphaFlagsKHR::OPAQUE)
}

fn present_mode(modes: &[vk::PresentModeKHR]) -> vk::PresentModeKHR {
    if modes.contains(&vk::PresentModeKHR::FIFO) {
        vk::PresentModeKHR::FIFO
    } else {
        modes.first().copied().unwrap_or(vk::PresentModeKHR::FIFO)
    }
}

fn swap_err(result: vk::Result) -> Error {
    eprintln!("vk swapchain: {result:?}");
    Error::Surface
}
