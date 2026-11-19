use super::{blit::RANGE, driver::Driver, frame::Frame, overlay::Overlay, window::WindowSurface};
use crate::{Error, context::Context};
use ash::vk;
use std::sync::Arc;

const FRAME_SLOTS: usize = 3;

pub(super) struct Swapchain {
    ctx: Arc<Context>,
    pub api: ash::khr::swapchain::Device,
    pub handle: vk::SwapchainKHR,
    pub extent: vk::Extent2D,
    pub requested: [u32; 2],
    pub srgb: bool,
    pub invalid: bool,
    pub images: Vec<vk::Image>,
    pub views: Vec<vk::ImageView>,
    pub overlay: Option<Overlay>,
    pub slots: Vec<Frame>,
    pub driver: Option<Driver>,
    next_slot: usize,
}

impl Swapchain {
    pub fn new(
        ctx: &Arc<Context>,
        window: &WindowSurface,
        size: [u32; 2],
        srgb: bool,
    ) -> Result<Option<Self>, Error> {
        let surface = window.handle()?;
        let capabilities = unsafe {
            window
                .loader
                .get_physical_device_surface_capabilities(ctx.physical, surface)
        }?;
        let extent = if capabilities.current_extent.width != u32::MAX {
            capabilities.current_extent
        } else {
            vk::Extent2D {
                width: size[0].clamp(
                    capabilities.min_image_extent.width,
                    capabilities.max_image_extent.width,
                ),
                height: size[1].clamp(
                    capabilities.min_image_extent.height,
                    capabilities.max_image_extent.height,
                ),
            }
        };
        if extent.width == 0 || extent.height == 0 {
            return Ok(None);
        }
        let formats = unsafe {
            window
                .loader
                .get_physical_device_surface_formats(ctx.physical, surface)
        }?;
        // Match the source's encoding, rather than applying an extra sRGB
        // transform to the already-encoded channels of a UNORM guest image.
        let preferred = if srgb {
            [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB]
        } else {
            [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM]
        };
        let format = preferred
            .into_iter()
            .find(|format| {
                formats.iter().any(|f| {
                    (f.format == *format || f.format == vk::Format::UNDEFINED)
                        && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                }) && format_features(ctx, *format).contains(
                    vk::FormatFeatureFlags::BLIT_DST
                        | vk::FormatFeatureFlags::COLOR_ATTACHMENT_BLEND,
                )
            })
            .ok_or(Error::NoDevice(
                "surface needs an SDR blit target with matching encoding",
            ))?;
        let usage = vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::COLOR_ATTACHMENT;
        if !capabilities.supported_usage_flags.contains(usage) {
            return Err(Error::NoDevice(
                "Vulkan surface needs transfer and color attachment usage",
            ));
        }
        let count = capabilities.min_image_count.saturating_add(1);
        let count = if capabilities.max_image_count == 0 {
            count
        } else {
            count.min(capabilities.max_image_count)
        };
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::INHERIT,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        ]
        .into_iter()
        .find(|a| capabilities.supported_composite_alpha.contains(*a))
        .ok_or(Error::NoDevice("surface lacks a composite alpha mode"))?;
        let mut info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(count)
            .image_format(format)
            .image_color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(capabilities.current_transform)
            .composite_alpha(alpha)
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true);
        let families = [ctx.family, ctx.present_family()];
        if families[0] != families[1] {
            info = info
                .image_sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&families);
        }
        let api = ash::khr::swapchain::Device::new(&ctx.instance, &ctx.vk);
        let handle = unsafe { api.create_swapchain(&info, None) }?;
        let mut result = Self {
            ctx: ctx.clone(),
            api,
            handle,
            extent,
            requested: size,
            srgb,
            invalid: false,
            images: Vec::new(),
            views: Vec::new(),
            overlay: None,
            slots: Vec::new(),
            driver: None,
            next_slot: 0,
        };
        result.images = unsafe { result.api.get_swapchain_images(handle) }?;
        for &image in &result.images {
            result.views.push(unsafe {
                ctx.vk.create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(image)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .subresource_range(RANGE)
                        .format(format),
                    None,
                )
            }?);
        }
        for _ in 0..FRAME_SLOTS.min(result.images.len()) {
            result.slots.push(Frame::new(ctx)?);
        }
        if result.slots.is_empty() {
            return Err(Error::Invalid("empty Vulkan swapchain"));
        }
        result.overlay = Some(Overlay::new(ctx, format, srgb, result.slots.len() as u32)?);
        result.driver = Some(Driver::start(
            ctx,
            handle,
            result.slots.len(),
            result.api.clone(),
        )?);
        Ok(Some(result))
    }

    pub fn frame_index(&mut self, timeout: u64) -> Result<Option<usize>, Error> {
        for offset in 0..self.slots.len() {
            let candidate = (self.next_slot + offset) % self.slots.len();
            if self.slots[candidate].reset(0)? {
                self.next_slot = (candidate + 1) % self.slots.len();
                return Ok(Some(candidate));
            }
        }
        let index = self.next_slot;
        if !self.slots[index].reset(timeout)? {
            return Ok(None);
        }
        self.next_slot = (index + 1) % self.slots.len();
        Ok(Some(index))
    }
}

impl Drop for Swapchain {
    fn drop(&mut self) {
        // Join WSI host users before retiring Vulkan fences, semaphores and
        // images. The queued GPU references still need their own proof.
        self.driver = None;
        self.slots.clear();
        self.overlay = None;
        unsafe {
            for view in self.views.drain(..) {
                self.ctx.vk.destroy_image_view(view, None);
            }
            self.api.destroy_swapchain(self.handle, None);
        }
    }
}

pub(super) fn format_features(ctx: &Context, format: vk::Format) -> vk::FormatFeatureFlags {
    unsafe {
        ctx.instance
            .get_physical_device_format_properties(ctx.physical, format)
    }
    .optimal_tiling_features
}
