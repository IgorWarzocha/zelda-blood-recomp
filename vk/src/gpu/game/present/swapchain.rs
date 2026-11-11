use super::*;

impl GameRenderer {
    pub(super) fn create_guest_swapchain(
        &self,
        requested: vk::Extent2D,
        source_srgb: bool,
    ) -> Result<Option<Present>, Error> {
        if self.surface == vk::SurfaceKHR::null() {
            return Err(Error::Surface);
        }
        if requested.width == 0 || requested.height == 0 {
            return Ok(None);
        }
        let surface = &self.loaded.surface;
        let capabilities = unsafe {
            surface.get_physical_device_surface_capabilities(self.adapter.physical, self.surface)
        }
        .map_err(|result| Error::Present {
            stage: "surface_capabilities",
            result: result.as_raw(),
        })?;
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
            surface.get_physical_device_surface_formats(self.adapter.physical, self.surface)
        }
        .map_err(|result| Error::Present {
            stage: "surface_formats",
            result: result.as_raw(),
        })?;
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
        let features = unsafe {
            self.loaded
                .instance()
                .get_physical_device_format_properties(self.adapter.physical, format.format)
        };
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
            .present_mode(vk::PresentModeKHR::FIFO)
            .clipped(true);
        let handle = match unsafe { self.logical.swapchain.create_swapchain(&info, None) } {
            Ok(handle) => handle,
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => return Ok(None),
            Err(result) => {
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
        let mut present = Present {
            loader: self.logical.swapchain.clone(),
            handle,
            initialized: vec![false; images.len()],
            ready,
            slots: Vec::with_capacity(PRESENT_SLOTS),
            next_slot: 0,
            views: Vec::new(),
            format: format.format,
            images,
            extent,
            requested,
            memory_sample: None,
        };
        for _ in 0..PRESENT_SLOTS {
            match unsafe {
                self.logical
                    .device
                    .create_semaphore(&vk::SemaphoreCreateInfo::default(), None)
            } {
                Ok(acquire) => present.slots.push(PresentSlot {
                    acquire,
                    submitted: None,
                }),
                Err(result) => {
                    present.destroy(&self.logical.device);
                    return Err(Error::Present {
                        stage: "create_acquire_semaphore",
                        result: result.as_raw(),
                    });
                }
            }
        }
        eprintln!(
            "vk: guest present storage {:?}, source_srgb={source_srgb}; encoded display values preserved",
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
                        present.destroy(&self.logical.device);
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
