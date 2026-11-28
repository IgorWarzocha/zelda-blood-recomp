use super::*;

impl GameRenderer {
    // Block-compatible colour views on drivers that reject the BC usage query.
    fn image_format_limits(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<(vk::ImageFormatProperties, bool), vk::Result> {
        match self.query_image_format(spec, flags, usage) {
            Ok(limits) => Ok((limits, false)),
            Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)
                if self.raw_bc_color_attachment(spec, flags, usage) =>
            {
                let sampled = usage & !vk::ImageUsageFlags::COLOR_ATTACHMENT;
                let limits = self.query_image_format(spec, flags, sampled)?;
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("vk: BC colour attachment format query rejected; using checked raw block view with extended usage"));
                Ok((limits, true))
            }
            Err(error) => Err(error),
        }
    }

    fn query_image_format(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> Result<vk::ImageFormatProperties, vk::Result> {
        self.logical.formats.image(
            spec.format,
            spec.kind,
            vk::ImageTiling::OPTIMAL,
            usage,
            flags,
        )
    }

    fn raw_bc_color_attachment(
        &self,
        spec: &TextureSpec<'_>,
        flags: vk::ImageCreateFlags,
        usage: vk::ImageUsageFlags,
    ) -> bool {
        if spec.kind != vk::ImageType::TYPE_2D
            || !usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT)
            || !flags.contains(
                vk::ImageCreateFlags::EXTENDED_USAGE
                    | vk::ImageCreateFlags::BLOCK_TEXEL_VIEW_COMPATIBLE,
            )
        {
            return false;
        }
        spec.view_formats.iter().any(|&format| {
            block_view_compatible(spec.format, format)
                && self
                    .logical
                    .formats
                    .format(format)
                    .optimal_tiling_features
                    .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
        })
    }

    pub fn create_texture(&mut self, id: u64, spec: &TextureSpec<'_>) -> Result<(), Error> {
        self.create_texture_samples(id, spec, 1)
    }

    pub fn create_texture_samples(
        &mut self,
        id: u64,
        spec: &TextureSpec<'_>,
        samples: u32,
    ) -> Result<(), Error> {
        if self.graphics.images.contains_key(&id) {
            return Err(Error::Phase);
        }
        let samples = match samples {
            1 => vk::SampleCountFlags::TYPE_1,
            2 => vk::SampleCountFlags::TYPE_2,
            4 => vk::SampleCountFlags::TYPE_4,
            8 => vk::SampleCountFlags::TYPE_8,
            _ => return Err(Error::Unsupported),
        };
        if self.is_faulted() {
            return Err(Error::Device);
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
            texture_failure(spec, "validate-image-spec", &failures);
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
            let version = self.adapter.api_version;
            if version < vk::API_VERSION_1_1 {
                texture_failure(spec, "3d-attachment-slices-require-vulkan-1.1", &[]);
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
        let (supported, raw_color) = self.image_format_limits(spec, flags, usage).map_err(
            |error| {
                texture_failure(spec, "get_physical_device_image_format_properties", &[]);
                eprintln!(
                    "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
                );
                Error::Unsupported
            },
        )?;
        if !supported.sample_counts.contains(samples)
            || e.width > supported.max_extent.width
            || e.height > supported.max_extent.height
            || e.depth > supported.max_extent.depth
            || spec.levels > supported.max_mip_levels
            || spec.layers > supported.max_array_layers
        {
            texture_failure(spec, "device-image-format-limits", &[]);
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
            formats,
        };
        self.poll_completed()?;
        if self.reuse_texture(id, &pool_key)? {
            return Ok(());
        }
        let mut list = vk::ImageFormatListCreateInfo::default().view_formats(&pool_key.formats);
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
        let mut created = unsafe { self.logical.device.create_image(&info, None) };
        if matches!(created, Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)) && raw_color {
            usage &= !vk::ImageUsageFlags::COLOR_ATTACHMENT;
            pool_key.usage = usage;
            info.usage = usage;
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("vk: BC colour attachment image unsupported; retaining sampled image, attachment use remains unsupported"));
            if self.reuse_texture(id, &pool_key)? {
                return Ok(());
            }
            created = unsafe { self.logical.device.create_image(&info, None) };
        }
        let handle = created.map_err(|error| {
            texture_failure(spec, "create_image", &[]);
            eprintln!(
                "vk.texture_failure result={error:?} effective_usage={usage:?} flags={flags:?}"
            );
            Error::Memory
        })?;
        let mut bind = || {
            self.lifetime.check_device_faults()?;
            self.poll_completed()?;
            self.logical.allocator.bind_local_image(handle).map_err(|result| {
                eprintln!("vk.texture_failure operation=allocate-and-bind-image id={id} result={result:?}");
                crate::gpu::memory::allocation_error(result)
            })
        };
        let memory = match bind() {
            Ok(memory) => memory,
            Err(error) => {
                unsafe { self.logical.device.destroy_image(handle, None) };
                return Err(error);
            }
        };
        let allocation_bytes = memory.size;
        if allocation_bytes == 0 {
            texture_failure(spec, "driver-returned-zero-image-allocation", &[]);
            eprintln!("vk.texture_failure effective_usage={usage:?} flags={flags:?}");
            unsafe { self.logical.device.destroy_image(handle, None) };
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
                    spec.format, spec.kind, allocation_bytes
                );
            }
        }
        let image = Texture {
            handle,
            memory,
            allocation_bytes,
            allocation_total: self.graphics.texture_memory.clone(),
            format: spec.format,
            extent: e,
            levels: spec.levels,
            layers: spec.layers,
            aspect: aspect(spec.format),
            initialized: vec![vk::ImageAspectFlags::empty(); subresources],
            generation: 0,
            samples,
            kind: spec.kind,
            pool_key,
        };
        self.graphics
            .texture_memory
            .allocated
            .fetch_add(allocation_bytes, std::sync::atomic::Ordering::AcqRel);
        self.install_texture(id, image)
    }

    fn reuse_texture(&mut self, id: u64, key: &pool::Key) -> Result<bool, Error> {
        let image = self
            .lifetime
            .image_pool
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .acquire(key);
        let Some(mut image) = image else {
            return Ok(false);
        };
        if let Err(error) = self.lifetime.check_device_faults() {
            self.lifetime
                .image_pool
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .put(&self.logical.device, image);
            return Err(error);
        }
        image.initialized.fill(vk::ImageAspectFlags::empty());
        image.generation = 0;
        self.install_texture(id, image)?;
        Ok(true)
    }

    fn install_texture(&mut self, id: u64, image: Texture) -> Result<(), Error> {
        let (handle, aspect, levels, layers) =
            (image.handle, image.aspect, image.levels, image.layers);
        self.graphics.images.insert(id, image);
        self.note_texture_write(id)?;
        let command = self.begin_graphics()?;
        self.note_image_uses(command, [handle]);
        super::super::command::image_barrier(
            &self.logical.device,
            command,
            handle,
            aspect,
            levels,
            layers,
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::GENERAL,
        );
        self.finish_graphics()
    }
}

fn block_view_compatible(base: vk::Format, view: vk::Format) -> bool {
    match (super::super::upload::block(base), super::super::upload::block(view)) {
        (Ok((bw, bh, bytes)), Ok((1, 1, view_bytes))) => (bw > 1 || bh > 1) && bytes == view_bytes,
        _ => false,
    }
}

fn texture_failure(spec: &TextureSpec<'_>, operation: &str, predicates: &[&str]) {
    eprintln!(
        "vk.texture_failure operation={operation} failed_predicates={predicates:?} format={:?} extent={:?} levels={} layers={} kind={:?} view_kind={:?} usage={:?} view_formats={:?}",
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
