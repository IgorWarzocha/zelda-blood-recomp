use super::*;

impl GameRenderer {
    pub fn create_texture(&mut self, id: u64, spec: &TextureSpec<'_>) -> Result<(), Error> {
        self.create_texture_samples(id, spec, 1)
    }

    pub fn create_texture_samples(
        &mut self,
        id: u64,
        spec: &TextureSpec<'_>,
        samples: u32,
    ) -> Result<(), Error> {
        let samples = super::super::super::native::sample_count(samples)?;
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.images.contains_key(&id) || self.graphics.views.contains_key(&id) {
            return Err(Error::Phase);
        }
        let e = spec.extent;
        if samples != vk::SampleCountFlags::TYPE_1
            && (spec.kind != vk::ImageType::TYPE_2D || spec.levels != 1)
        {
            return Err(Error::Unsupported);
        }
        let allowed_usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::STORAGE
            | vk::ImageUsageFlags::COLOR_ATTACHMENT
            | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        let mut failures = Vec::new();
        let mut first_error = None;
        macro_rules! reject {
            ($condition:expr, $error:expr, $predicate:literal) => {
                if $condition {
                    first_error.get_or_insert($error);
                    failures.push($predicate);
                }
            };
        }
        reject!(
            !allowed_usage.contains(spec.usage),
            Error::Unsupported,
            "usage subset of allowed image usage"
        );
        let class = format_class(spec.format);
        reject!(
            class.is_none(),
            Error::Unsupported,
            "base format has known compatibility class"
        );
        reject!(
            class.is_some_and(|class| {
                spec.view_formats.iter().any(|&f| {
                    format_class(f) != Some(class) && !block_view_compatible(spec.format, f)
                })
            }),
            Error::Unsupported,
            "every view format matches base class or compressed block byte size"
        );
        reject!(
            e.width == 0
                || e.height == 0
                || e.depth == 0
                || spec.levels == 0
                || spec.layers == 0
                || spec.usage.is_empty(),
            Error::Memory,
            "nonzero extent, levels, layers and usage"
        );
        reject!(
            spec.levels > 32 - e.width.max(e.height).max(e.depth).leading_zeros(),
            Error::Memory,
            "mip levels fit maximum extent dimension"
        );
        let subresources = usize::try_from(u64::from(spec.levels) * u64::from(spec.layers));
        reject!(
            subresources.is_err(),
            Error::Memory,
            "subresource count fits usize"
        );
        reject!(
            !matches!(
                spec.kind,
                vk::ImageType::TYPE_1D | vk::ImageType::TYPE_2D | vk::ImageType::TYPE_3D
            ),
            Error::Unsupported,
            "supported image dimensionality"
        );
        reject!(
            (spec.kind == vk::ImageType::TYPE_1D && (e.height != 1 || e.depth != 1))
                || (spec.kind == vk::ImageType::TYPE_2D && e.depth != 1)
                || (spec.kind == vk::ImageType::TYPE_3D && spec.layers != 1),
            Error::Unsupported,
            "extent and layers match image dimensionality"
        );
        let cube = spec.view_kind == vk::ImageViewType::CUBE
            || spec.view_kind == vk::ImageViewType::CUBE_ARRAY;
        reject!(
            cube && (e.width != e.height
                || spec.layers % 6 != 0
                || spec.kind != vk::ImageType::TYPE_2D),
            Error::Unsupported,
            "cube image is square 2D with layers divisible by six"
        );
        if let Some(error) = first_error {
            texture_failure(id, spec, "validate-image-spec", &failures);
            return Err(error);
        }
        let subresources = subresources.map_err(|_| Error::Memory)?;
        let mut flags = vk::ImageCreateFlags::empty();
        let block_views = spec
            .view_formats
            .iter()
            .any(|&f| block_view_compatible(spec.format, f));
        if block_views {
            flags |= vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE;
        }
        // Core Vulkan 1.1 attachment views of 3D images. Sampling/storage of
        // a 2D slice is a separate extension contract, not enabled by this.
        let attachment_slices = spec.kind == vk::ImageType::TYPE_3D
            && spec.usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT);
        if attachment_slices {
            let version = unsafe {
                self.loaded
                    .instance()
                    .get_physical_device_properties(self.adapter.physical)
            }
            .api_version;
            if version < vk::API_VERSION_1_1 {
                texture_failure(id, spec, "3d-attachment-slices-require-vulkan-1.1", &[]);
                eprintln!("vk.texture_failure api_version={version:#x}");
                return Err(Error::Unsupported);
            }
            flags |= vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE;
        }
        if cube {
            flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
        }
        if !spec.view_formats.is_empty() || samples != vk::SampleCountFlags::TYPE_1 {
            flags |= vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE;
        }
        let mut usage =
            spec.usage | vk::ImageUsageFlags::TRANSFER_SRC | vk::ImageUsageFlags::TRANSFER_DST;
        if self.logical.attachment_feedback
            && !block_views
            && usage.contains(vk::ImageUsageFlags::SAMPLED)
            && usage.intersects(
                vk::ImageUsageFlags::COLOR_ATTACHMENT
                    | vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
            )
        {
            usage |= vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT;
        }
        let (supported, raw_color) = self.image_format_limits(id, spec, flags, usage)?;
        if !supported.sample_counts.contains(samples)
            || e.width > supported.max_extent.width
            || e.height > supported.max_extent.height
            || e.depth > supported.max_extent.depth
            || spec.levels > supported.max_mip_levels
            || spec.layers > supported.max_array_layers
        {
            texture_failure(id, spec, "device-image-format-limits", &[]);
            eprintln!(
                "vk.texture_failure supported={supported:?} effective_usage={usage:?} flags={flags:?}"
            );
            return Err(Error::Unsupported);
        }
        let mut formats = spec.view_formats.to_vec();
        if samples != vk::SampleCountFlags::TYPE_1
            && aspect(spec.format) == vk::ImageAspectFlags::COLOR
        {
            formats.extend(compatible_texture_view_formats(spec.format));
            formats.sort_by_key(|f| f.as_raw());
            formats.dedup();
        }
        if !formats.contains(&spec.format) {
            formats.push(spec.format);
        }
        let mut pool_key = pool::Key {
            format: spec.format,
            extent: (e.width, e.height, e.depth),
            levels: spec.levels,
            layers: spec.layers,
            samples,
            kind: spec.kind,
            flags,
            usage,
            list_enabled: !spec.view_formats.is_empty() || samples != vk::SampleCountFlags::TYPE_1,
            formats: formats.clone(),
        };
        let pooled = self
            .lifetime
            .image_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .acquire(&pool_key);
        if let Some(mut image) = pooled {
            image.initialized.fill(vk::ImageAspectFlags::empty());
            image.generation = 0;
            return self.install_texture(id, spec, image);
        }
        let mut list = vk::ImageFormatListCreateInfo::default().view_formats(&formats);
        let mut info = vk::ImageCreateInfo::default()
            .flags(flags)
            .image_type(spec.kind)
            .format(spec.format)
            .extent(e)
            .mip_levels(spec.levels)
            .array_layers(spec.layers)
            .samples(samples)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        if !spec.view_formats.is_empty() || samples != vk::SampleCountFlags::TYPE_1 {
            info = info.push_next(&mut list);
        }
        let device = &self.logical.device;
        let mut created = unsafe { device.create_image(&info, None) };
        if created.is_err() && raw_color {
            usage = vk::ImageUsageFlags::from_raw(
                usage.as_raw() & !vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw(),
            );
            pool_key.usage = usage;
            info.usage = usage;
            static REFUSED: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !REFUSED.swap(true, std::sync::atomic::Ordering::Relaxed) {
                eprintln!(
                    "vk: driver refused BC colour-attachment image format={:?} extent={e:?}; sampled image only (Hookshot c044631be570)",
                    spec.format
                );
            }
            created = unsafe { device.create_image(&info, None) };
        }
        let handle = created.map_err(|error| {
            texture_failure(id, spec, "create_image", &[]);
            eprintln!(
                "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
            );
            Error::Memory
        })?;
        let requirements = unsafe { device.get_image_memory_requirements(handle) };
        if requirements.size == 0 {
            texture_failure(id, spec, "driver-returned-zero-image-allocation", &[]);
            eprintln!("vk.texture_failure effective_usage={usage:?} flags={flags:?}");
            unsafe { device.destroy_image(handle, None) };
            return Err(Error::Unsupported);
        }
        if block_views {
            static REPORTED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let bit = if spec.kind == vk::ImageType::TYPE_3D {
                2
            } else {
                1
            };
            if REPORTED.fetch_or(bit, std::sync::atomic::Ordering::Relaxed) & bit == 0 {
                eprintln!(
                    "vk: native compressed-block render views format={:?} kind={:?} extent={e:?} flags={flags:?} allocation_bytes={}",
                    spec.format, spec.kind, requirements.size
                );
            }
        }
        let memory = match super::super::super::super::memory::allocate(
            device,
            &self.adapter.memory,
            requirements,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        ) {
            Ok(memory) => memory,
            Err(error) => {
                texture_failure(id, spec, "allocate-image-memory", &[]);
                eprintln!("vk.texture_failure error={error:?} requirements={requirements:?}");
                unsafe { device.destroy_image(handle, None) };
                return Err(error);
            }
        };
        if let Err(error) = unsafe { device.bind_image_memory(handle, memory, 0) } {
            texture_failure(id, spec, "bind_image_memory", &[]);
            eprintln!("vk.texture_failure result={error:?} requirements={requirements:?}");
            unsafe {
                device.destroy_image(handle, None);
                device.free_memory(memory, None);
            }
            return Err(Error::Memory);
        }
        let image = Texture {
            handle,
            memory,
            allocation_bytes: requirements.size,
            allocation_total: self.graphics.texture_allocated.clone(),
            format: spec.format,
            extent: e,
            levels: spec.levels,
            layers: spec.layers,
            aspect: aspect(spec.format),
            usage,
            initialized: vec![vk::ImageAspectFlags::empty(); subresources],
            generation: 0,
            samples,
            view_formats: formats,
            kind: spec.kind,
            cube,
            attachment_slices,
            pool_key,
        };
        self.graphics
            .texture_allocated
            .fetch_add(requirements.size, std::sync::atomic::Ordering::AcqRel);
        self.install_texture(id, spec, image)
    }

    /// Hookshot c044631be570. AMD (vendor 0x1002, including this renderer's
    /// discrete RADV) can reject a block-compressed format combined with
    /// COLOR_ATTACHMENT. The raw integer block view still supports that usage
    /// when the image is created with EXTENDED_USAGE and BLOCK_TEXEL_VIEW_COMPATIBLE.
    /// Limits come from the query without the colour-attachment bit.
    fn image_format_limits(
        &self,
        id: u64,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<(vk::ImageFormatProperties, bool), Error> {
        match self.query_image_format(spec, flags, usage) {
            Ok(supported) => Ok((supported, false)),
            Err(error) if self.raw_bc_color_attachment(spec, flags, usage) => {
                let sampled = vk::ImageUsageFlags::from_raw(
                    usage.as_raw() & !vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw(),
                );
                match self.query_image_format(spec, flags, sampled) {
                    Ok(supported) => {
                        static TAKEN: std::sync::atomic::AtomicBool =
                            std::sync::atomic::AtomicBool::new(false);
                        if !TAKEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                            eprintln!(
                                "vk: BC image format={:?} extent={:?} as a raw colour attachment: properties query returned {error:?} (Hookshot c044631be570)",
                                spec.format, spec.extent
                            );
                        }
                        Ok((supported, true))
                    }
                    Err(_) => {
                        texture_failure(
                            id,
                            spec,
                            "get_physical_device_image_format_properties",
                            &[],
                        );
                        eprintln!(
                            "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
                        );
                        Err(Error::Unsupported)
                    }
                }
            }
            Err(error) => {
                texture_failure(id, spec, "get_physical_device_image_format_properties", &[]);
                eprintln!(
                    "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
                );
                Err(Error::Unsupported)
            }
        }
    }

    fn query_image_format(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<vk::ImageFormatProperties, vk::Result> {
        unsafe {
            self.loaded
                .instance()
                .get_physical_device_image_format_properties(
                    self.adapter.physical,
                    spec.format,
                    spec.kind,
                    vk::ImageTiling::OPTIMAL,
                    usage,
                    flags,
                )
        }
    }

    fn raw_bc_color_attachment(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> bool {
        if spec.kind == vk::ImageType::TYPE_3D
            || !usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            || !flags.contains(vk::ImageCreateFlags::EXTENDED_USAGE)
            || !flags.contains(vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE)
        {
            return false;
        }
        spec.view_formats.iter().any(|&format| {
            block_view_compatible(spec.format, format)
                && unsafe {
                    self.loaded
                        .instance()
                        .get_physical_device_format_properties(self.adapter.physical, format)
                        .optimal_tiling_features
                        .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
                }
        })
    }

    fn install_texture(
        &mut self,
        id: u64,
        spec: &TextureSpec<'_>,
        image: Texture,
    ) -> Result<(), Error> {
        let handle = image.handle;
        self.graphics.images.insert(id, image);
        self.note_texture_write(id)?;
        let command = self.begin_graphics().map_err(|error| {
            texture_failure(id, spec, "begin-image-layout-command", &[]);
            eprintln!("vk.texture_failure error={error:?}");
            error
        })?;
        super::super::command::image_barrier(
            &self.logical.device,
            command,
            handle,
            aspect(spec.format),
            spec.levels,
            spec.layers,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
        );
        self.finish_graphics().map_err(|error| {
            texture_failure(id, spec, "submit-image-layout-command", &[]);
            eprintln!("vk.texture_failure error={error:?}");
            error
        })
    }
}

fn texture_failure(id: u64, spec: &TextureSpec<'_>, operation: &str, predicates: &[&str]) {
    eprintln!(
        "vk.texture_failure operation={operation} id={id} failed_predicates={predicates:?} format={:?} extent={:?} levels={} layers={} kind={:?} view_kind={:?} usage={:?} view_formats={:?}",
        spec.format,
        spec.extent,
        spec.levels,
        spec.layers,
        spec.kind,
        spec.view_kind,
        spec.usage,
        spec.view_formats
    );
}
