use super::*;
use ash::vk::Handle;

impl GameRenderer {
    /// A lost `VkSurfaceKHR` cannot be reused. Retire its swapchain, destroy
    /// it, and let the next attempt call the startup factory.
    pub(super) fn invalidate_lost_surface(&mut self) -> Result<(), Error> {
        self.retire_guest_swapchain()?;
        let previous = self.lifetime.exchange_surface(vk::SurfaceKHR::null());
        self.surface = vk::SurfaceKHR::null();
        if previous != vk::SurfaceKHR::null() {
            self.loaded.destroy_surface(previous);
        }
        self.surface_lost = true;
        if self.surface_loss_logs < 8 {
            self.surface_loss_logs += 1;
            eprintln!("vk: presentation surface lost; will retry with a replacement");
        }
        Ok(())
    }

    /// Ask the startup factory for a surface the graphics queue can present to.
    /// Attempts are 250 ms apart. `false` leaves presentation unavailable.
    pub(super) fn try_replacement_surface(&mut self) -> Result<bool, Error> {
        if self.surface != vk::SurfaceKHR::null() {
            return Ok(true);
        }
        let now = std::time::Instant::now();
        if self.next_surface_attempt.is_some_and(|at| now < at) {
            return Ok(false);
        }
        self.next_surface_attempt = Some(now + std::time::Duration::from_millis(250));
        let raw = (self.surface_factory)(self.loaded.instance().handle().as_raw());
        let surface = vk::SurfaceKHR::from_raw(raw);
        if surface == vk::SurfaceKHR::null() {
            return Ok(false);
        }
        match unsafe {
            self.loaded.surface.get_physical_device_surface_support(
                self.adapter.physical,
                self.adapter.family,
                surface,
            )
        } {
            Ok(true) => {
                let previous = self.lifetime.exchange_surface(surface);
                self.surface = surface;
                if previous != vk::SurfaceKHR::null() {
                    self.loaded.destroy_surface(previous);
                }
                Ok(true)
            }
            Ok(false) => {
                self.loaded.destroy_surface(surface);
                if self.surface_loss_logs < 8 {
                    self.surface_loss_logs += 1;
                    eprintln!(
                        "vk: replacement surface cannot be presented by queue family {}",
                        self.adapter.family
                    );
                }
                Ok(false)
            }
            // The replacement itself is already lost. Keep retrying; do not
            // install it. Any other result is a real failure.
            Err(vk::Result::ERROR_SURFACE_LOST_KHR) => {
                self.loaded.destroy_surface(surface);
                if self.surface_loss_logs < 8 {
                    self.surface_loss_logs += 1;
                    eprintln!("vk: replacement presentation surface was lost");
                }
                Ok(false)
            }
            Err(result) => {
                self.loaded.destroy_surface(surface);
                Err(Error::Present {
                    stage: "replacement_surface_support",
                    result: result.as_raw(),
                })
            }
        }
    }

    fn reject_lost_surface(&mut self, result: vk::Result) -> Result<bool, Error> {
        if result != vk::Result::ERROR_SURFACE_LOST_KHR {
            return Ok(false);
        }
        self.invalidate_lost_surface()?;
        Ok(true)
    }

    pub(super) fn create_guest_swapchain(
        &mut self,
        requested: vk::Extent2D,
        source_srgb: bool,
    ) -> Result<Option<Present>, Error> {
        if self.surface == vk::SurfaceKHR::null() {
            return Err(Error::Surface);
        }
        if requested.width == 0 || requested.height == 0 {
            return Ok(None);
        }
        let physical = self.adapter.physical;
        let window_surface = self.surface;
        let capabilities = unsafe {
            self.loaded
                .surface
                .get_physical_device_surface_capabilities(physical, window_surface)
        };
        let capabilities = match capabilities {
            Ok(capabilities) => capabilities,
            Err(result) => {
                if self.reject_lost_surface(result)? {
                    return Ok(None);
                }
                return Err(Error::Present {
                    stage: "surface_capabilities",
                    result: result.as_raw(),
                });
            }
        };
        // A minimized/unmapped surface may report no drawable extent. Do not
        // clamp a requested extent into an empty capability range.
        if capabilities.current_extent.width == 0
            || capabilities.current_extent.height == 0
            || capabilities.max_image_extent.width == 0
            || capabilities.max_image_extent.height == 0
        {
            return Ok(None);
        }
        if !capabilities
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TRANSFER_DST)
        {
            return Err(Error::Unsupported);
        }
        let formats = unsafe {
            self.loaded
                .surface
                .get_physical_device_surface_formats(physical, window_surface)
        };
        let formats = match formats {
            Ok(formats) => formats,
            Err(result) => {
                if self.reject_lost_surface(result)? {
                    return Ok(None);
                }
                return Err(Error::Present {
                    stage: "surface_formats",
                    result: result.as_raw(),
                });
            }
        };
        // The guest's final display image already contains encoded RGB. An
        // UNORM -> sRGB blit would apply another encoding curve and wash it out.
        // Match storage transfers: UNORM copies its values, sRGB decodes and
        // re-encodes. Do not silently fall back across that boundary.
        let preferred = if source_srgb {
            [vk::Format::B8G8R8A8_SRGB, vk::Format::R8G8B8A8_SRGB]
        } else {
            [vk::Format::B8G8R8A8_UNORM, vk::Format::R8G8B8A8_UNORM]
        };
        let format = preferred
            .into_iter()
            .find_map(|wanted| {
                formats.iter().find(|f| {
                    f.format == wanted && f.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
                })
            })
            .ok_or(Error::Unsupported)?;
        let features = self.logical.formats.format(format.format);
        if !features
            .optimal_tiling_features
            .contains(vk::FormatFeatureFlags::BLIT_DST)
        {
            return Err(Error::Unsupported);
        }
        let extent = if capabilities.current_extent.width != u32::MAX {
            capabilities.current_extent
        } else {
            vk::Extent2D {
                width: requested.width.clamp(
                    capabilities.min_image_extent.width,
                    capabilities.max_image_extent.width,
                ),
                height: requested.height.clamp(
                    capabilities.min_image_extent.height,
                    capabilities.max_image_extent.height,
                ),
            }
        };
        if extent.width == 0 || extent.height == 0 {
            return Ok(None);
        }
        let mut count = capabilities.min_image_count.saturating_add(1);
        if capabilities.max_image_count != 0 {
            count = count.min(capabilities.max_image_count);
        }
        let alpha = [
            vk::CompositeAlphaFlagsKHR::OPAQUE,
            vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
            vk::CompositeAlphaFlagsKHR::INHERIT,
        ]
        .into_iter()
        .find(|a| capabilities.supported_composite_alpha.contains(*a))
        .ok_or(Error::Surface)?;
        let overlay = capabilities
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::COLOR_ATTACHMENT);
        let usage = vk::ImageUsageFlags::TRANSFER_DST
            | if overlay {
                vk::ImageUsageFlags::COLOR_ATTACHMENT
            } else {
                vk::ImageUsageFlags::empty()
            };
        let present_modes = unsafe {
            self.loaded
                .surface
                .get_physical_device_surface_present_modes(physical, window_surface)
        };
        let present_modes = match present_modes {
            Ok(modes) => modes,
            Err(result) => {
                if self.reject_lost_surface(result)? {
                    return Ok(None);
                }
                return Err(Error::Present {
                    stage: "surface_present_modes",
                    result: result.as_raw(),
                });
            }
        };
        let present_mode = select_present_mode(&present_modes);
        let info = vk::SwapchainCreateInfoKHR::default()
            .surface(self.surface)
            .min_image_count(count)
            .image_format(format.format)
            .image_color_space(format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(capabilities.current_transform)
            .composite_alpha(alpha)
            .present_mode(present_mode)
            .clipped(true);
        let handle = match unsafe { self.logical.swapchain.create_swapchain(&info, None) } {
            Ok(handle) => handle,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => return Ok(None),
            Err(result) => {
                if self.reject_lost_surface(result)? {
                    return Ok(None);
                }
                return Err(Error::Present {
                    stage: "create_swapchain",
                    result: result.as_raw(),
                });
            }
        };
        let images = match unsafe { self.logical.swapchain.get_swapchain_images(handle) } {
            Ok(images) => images,
            Err(result) => {
                unsafe { self.logical.swapchain.destroy_swapchain(handle, None) };
                if self.reject_lost_surface(result)? {
                    return Ok(None);
                }
                return Err(Error::Present {
                    stage: "get_swapchain_images",
                    result: result.as_raw(),
                });
            }
        };
        let mut ready = Vec::new();
        for _ in &images {
            match unsafe {
                self.logical
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            } {
                Ok(semaphore) => ready.push(semaphore),
                Err(result) => {
                    for semaphore in ready {
                        unsafe { self.logical.device.destroy_semaphore(semaphore, None) };
                    }
                    unsafe { self.logical.swapchain.destroy_swapchain(handle, None) };
                    return Err(Error::Present {
                        stage: "create_present_semaphore",
                        result: result.as_raw(),
                    });
                }
            }
        }
        let image_fence = match unsafe {
            self.logical
                .device
                .create_fence(&vk::FenceCreateInfo::default(), None)
        } {
            Ok(fence) => fence,
            Err(result) => {
                for semaphore in ready {
                    unsafe { self.logical.device.destroy_semaphore(semaphore, None) };
                }
                unsafe { self.logical.swapchain.destroy_swapchain(handle, None) };
                return Err(Error::Present {
                    stage: "create_acquire_fence",
                    result: result.as_raw(),
                });
            }
        };
        let mut present = Present {
            loader: self.logical.swapchain.clone(),
            handle,
            initialized: vec![false; images.len()],
            ready,
            image_submitted: vec![None; images.len()],
            slots: Vec::with_capacity(PRESENT_SLOTS),
            next_slot: 0,
            image_fence,
            image_pending: false,
            held: None,
            views: Vec::new(),
            format: format.format,
            images,
            extent,
            requested,
        };
        for _ in 0..2 {
            present.slots.push(PresentSlot { submitted: None });
        }
        eprintln!(
            "vk: guest present storage {:?}, mode={present_mode:?}, source_srgb={source_srgb}; encoded display values preserved",
            format.format
        );
        if overlay {
            for &image in &present.images {
                let range = vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1);
                match unsafe {
                    self.logical.device.create_image_view(
                        &vk::ImageViewCreateInfo::default()
                            .image(image)
                            .view_type(vk::ImageViewType::TYPE_2D)
                            .format(format.format)
                            .subresource_range(range),
                        None,
                    )
                } {
                    Ok(view) => present.views.push(view),
                    Err(result) => {
                        let mut abandoned = Vec::new();
                        present.destroy(&self.logical.device, &mut abandoned);
                        if !abandoned.is_empty() {
                            eprintln!(
                                "vk present: {} acquire fence(s) abandoned during swapchain setup",
                                abandoned.len()
                            );
                        }
                        return Err(Error::Present {
                            stage: "create_present_image_view",
                            result: result.as_raw(),
                        });
                    }
                }
            }
        }
        Ok(Some(present))
    }
}

fn select_present_mode(supported: &[vk::PresentModeKHR]) -> vk::PresentModeKHR {
    let requested = std::env::var("VK_PRESENT")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase());
    let has = |mode| supported.contains(&mode);
    match requested.as_deref() {
        Some("fifo") => vk::PresentModeKHR::FIFO,
        Some("immediate") => {
            if has(vk::PresentModeKHR::IMMEDIATE) {
                vk::PresentModeKHR::IMMEDIATE
            } else if has(vk::PresentModeKHR::MAILBOX) {
                vk::PresentModeKHR::MAILBOX
            } else {
                vk::PresentModeKHR::FIFO
            }
        }
        Some("mailbox") | None | Some("") => {
            if has(vk::PresentModeKHR::MAILBOX) {
                vk::PresentModeKHR::MAILBOX
            } else {
                vk::PresentModeKHR::FIFO
            }
        }
        Some(other) => {
            eprintln!(
                "vk: unrecognized VK_PRESENT={other:?} (expected mailbox, fifo, or immediate); preferring mailbox"
            );
            if has(vk::PresentModeKHR::MAILBOX) {
                vk::PresentModeKHR::MAILBOX
            } else {
                vk::PresentModeKHR::FIFO
            }
        }
    }
}
