use super::*;

pub(in crate::gpu::game::graphics) struct View {
    pub identity: crate::gpu::resource_identity::Identity,
    pub handle: vk::ImageView,
    pub image: u64,
    pub format: vk::Format,
    pub aspect: vk::ImageAspectFlags,
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
    pub usage: vk::ImageUsageFlags,
    /// base_layer addresses a Z slice, not a Vulkan array layer.
    pub depth_slice: bool,
    pub heap: [Option<crate::gpu::descriptor_heap::Bytes>; 4],
}

impl GameRenderer {
    pub(in crate::gpu::game) fn scene_texture_written(&mut self, id: u64) -> Result<(), Error> {
        self.graphics
            .images
            .get_mut(&id)
            .ok_or(Error::Missing)?
            .initialized[0] |= vk::ImageAspectFlags::COLOR;
        self.note_texture_write(id)
    }

    pub fn create_texture_view(
        &mut self,
        id: u64,
        image_id: u64,
        spec: &TextureView,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.views.contains_key(&id) {
            return Err(Error::Phase);
        }
        let image = self.graphics.images.get(&image_id).ok_or(Error::Missing)?;
        let depth_slice =
            image.kind == vk::ImageType::TYPE_3D && spec.kind == vk::ImageViewType::TYPE_2D;
        let shape = match spec.kind {
            vk::ImageViewType::TYPE_1D => image.kind == vk::ImageType::TYPE_1D && spec.layers == 1,
            vk::ImageViewType::TYPE_1D_ARRAY => image.kind == vk::ImageType::TYPE_1D,
            vk::ImageViewType::TYPE_2D => {
                (image.kind == vk::ImageType::TYPE_2D || image.attachment_slices)
                    && spec.layers == 1
            }
            vk::ImageViewType::TYPE_2D_ARRAY => image.kind == vk::ImageType::TYPE_2D,
            vk::ImageViewType::TYPE_3D => {
                image.kind == vk::ImageType::TYPE_3D && spec.layers == 1 && spec.base_layer == 0
            }
            vk::ImageViewType::CUBE => image.cube && spec.layers == 6,
            vk::ImageViewType::CUBE_ARRAY => image.cube && spec.layers % 6 == 0,
            _ => false,
        };
        let mut failures = Vec::new();
        macro_rules! reject {
            ($condition:expr, $predicate:literal) => {
                if $condition {
                    failures.push($predicate);
                }
            };
        }
        reject!(
            !shape,
            "view kind and layer shape compatible with image kind/cube flag"
        );
        reject!(spec.levels == 0, "nonzero mip level count");
        reject!(spec.layers == 0, "nonzero layer count");
        let block_view = block_view_compatible(image.format, spec.format);
        reject!(
            block_view && (spec.levels != 1 || spec.layers != 1),
            "uncompressed block view selects exactly one mip and one slice/layer"
        );
        reject!(
            depth_slice
                && (spec.levels != 1
                    || spec.aspect != vk::ImageAspectFlags::COLOR
                    || spec.usage != vk::ImageUsageFlags::COLOR_ATTACHMENT),
            "3D slice view is one color attachment mip, not sampled/storage"
        );
        reject!(
            spec.base_level
                .checked_add(spec.levels)
                .is_none_or(|n| n > image.levels),
            "view mip range contained by image"
        );
        let layer_limit = if depth_slice {
            image
                .extent
                .depth
                .checked_shr(spec.base_level)
                .unwrap_or(0)
                .max(1)
        } else {
            image.layers
        };
        reject!(
            spec.base_layer
                .checked_add(spec.layers)
                .is_none_or(|n| n > layer_limit),
            "view layer range contained by array layers or selected mip Z slices"
        );
        reject!(
            !image.view_formats().contains(&spec.format),
            "view format in image format list"
        );
        reject!(
            !image.aspect.contains(spec.aspect),
            "view aspects subset of image aspects"
        );
        reject!(spec.aspect.is_empty(), "nonempty view aspects");
        reject!(
            !image.usage.contains(spec.usage),
            "view usage subset of image usage"
        );
        reject!(spec.usage.is_empty(), "nonempty view usage");
        // Only ask the driver about a format already accepted by the image.
        let features = image.view_formats().contains(&spec.format).then(|| {
            self.logical
                .formats
                .format(spec.format)
                .optimal_tiling_features
        });
        let mut required = vk::FormatFeatureFlags::empty();
        if spec.usage.contains(vk::ImageUsageFlags::SAMPLED) {
            required |= vk::FormatFeatureFlags::SAMPLED_IMAGE;
        }
        if spec.usage.contains(vk::ImageUsageFlags::STORAGE) {
            required |= vk::FormatFeatureFlags::STORAGE_IMAGE;
        }
        if spec.usage.contains(vk::ImageUsageFlags::COLOR_ATTACHMENT) {
            required |= vk::FormatFeatureFlags::COLOR_ATTACHMENT;
        }
        if spec
            .usage
            .contains(vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT)
        {
            required |= vk::FormatFeatureFlags::DEPTH_STENCIL_ATTACHMENT;
        }
        reject!(
            features.is_some_and(|features| !features.contains(required)),
            "optimal tiling features contain required view usage features"
        );
        if !failures.is_empty() {
            view_failure(id, image_id, spec, image, "validate-view-spec", &failures);
            eprintln!(
                "vk.view_failure available_features={features:?} required_features={required:?}"
            );
            return Err(Error::Unsupported);
        }
        // Attachment feedback views must also allow sampling, even when the
        // NVN attachment view itself is never bound as a sampled descriptor.
        let mut effective_usage = spec.usage;
        if image
            .usage
            .contains(vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT)
            && !depth_slice
            && features.is_some_and(|f| f.contains(vk::FormatFeatureFlags::SAMPLED_IMAGE))
        {
            effective_usage |=
                vk::ImageUsageFlags::ATTACHMENT_FEEDBACK_LOOP_EXT | vk::ImageUsageFlags::SAMPLED;
        }
        let mut usage = vk::ImageViewUsageCreateInfo::default().usage(effective_usage);
        let info = vk::ImageViewCreateInfo::default()
            .image(image.handle)
            .view_type(spec.kind)
            .format(spec.format)
            .components(spec.components)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(spec.aspect)
                    .base_mip_level(spec.base_level)
                    .level_count(spec.levels)
                    .base_array_layer(spec.base_layer)
                    .layer_count(spec.layers),
            )
            .push_next(&mut usage);
        let handle = unsafe { self.logical.device.create_image_view(&info, None) }
            .map_err(|error| {
                view_failure(id, image_id, spec, image, "create_image_view", &[]);
                eprintln!("vk.view_failure result={error:?} available_features={features:?} required_features={required:?}");
                Error::Unsupported
            })?;
        let heap = if let Some(native) = &self.logical.native_graphics {
            match super::super::heap::view::descriptors(
                &native.heap,
                &self.logical.device,
                &info,
                effective_usage,
            ) {
                Ok(heap) => heap,
                Err(error) => {
                    unsafe {
                        self.logical.device.destroy_image_view(handle, None);
                    }
                    return Err(error);
                }
            }
        } else {
            std::array::from_fn(|_| None)
        };
        self.graphics.views.insert(
            id,
            View {
                identity: crate::gpu::resource_identity::Identity::new(),
                handle,
                image: image_id,
                format: spec.format,
                aspect: spec.aspect,
                base_level: spec.base_level,
                levels: spec.levels,
                base_layer: spec.base_layer,
                layers: spec.layers,
                usage: effective_usage,
                depth_slice,
                heap,
            },
        );
        self.graphics.image_view_owners.insert(image_id);
        Ok(())
    }
}

fn view_failure(
    id: u64,
    image_id: u64,
    spec: &TextureView,
    image: &Texture,
    operation: &str,
    predicates: &[&str],
) {
    eprintln!(
        "vk.view_failure operation={operation} id={id} image={image_id} failed_predicates={predicates:?} format={:?} kind={:?} aspect={:?} base_level={} levels={} base_layer={} layers={} components={:?} usage={:?}",
        spec.format,
        spec.kind,
        spec.aspect,
        spec.base_level,
        spec.levels,
        spec.base_layer,
        spec.layers,
        spec.components,
        spec.usage
    );
    eprintln!(
        "vk.view_failure image_format={:?} image_extent={:?} image_levels={} image_layers={} image_aspect={:?} image_usage={:?} image_view_formats={:?} image_kind={:?} image_cube={} attachment_slices={}",
        image.format,
        image.extent,
        image.levels,
        image.layers,
        image.aspect,
        image.usage,
        image.view_formats(),
        image.kind,
        image.cube,
        image.attachment_slices
    );
}
