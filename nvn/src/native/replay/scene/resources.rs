//! Private postprocess images retain their own native identities and lifetimes.
use super::*;
use std::collections::HashMap;
use vk::graphics as g;

struct Mapping {
    image: u64,
    format: v::Format,
    size: [u32; 2],
    hdr: bool,
    aliases: Vec<v::Format>,
}

#[derive(Default)]
pub(super) struct Resources {
    images: HashMap<u64, Mapping>,
    views: HashMap<(u64, u64), u64>,
    depths: HashMap<(u64, [u32; 2]), u64>,
    owned_images: Vec<u64>,
    owned_views: Vec<u64>,
}

impl Resources {
    pub(super) fn image(&self, original: u64) -> Option<u64> {
        self.images.get(&original).map(|mapping| mapping.image)
    }

    /// External outputs keep their existing owner; only derived views belong here.
    pub(super) fn map_external(
        &mut self,
        original: u64,
        image: u64,
        format: v::Format,
        size: [u32; 2],
        hdr: bool,
    ) {
        self.images.insert(
            original,
            Mapping {
                image,
                format,
                size,
                hdr,
                aliases: Vec::new(),
            },
        );
    }
}

impl Executor {
    pub(super) fn scene_private_depth(
        &mut self,
        resources: &mut Resources,
        original: u64,
        size: [u32; 2],
    ) -> Result<g::DepthTarget, Error> {
        let specification = self
            .textures
            .values()
            .flat_map(|texture| texture.views.values())
            .find(|view| view.id == original)
            .map(|view| &view.specification)
            .ok_or(Error::Argument)?;
        if specification.kind != v::ImageViewType::TYPE_2D
            || specification.format != v::Format::D32_SFLOAT
            || specification.aspect != v::ImageAspectFlags::DEPTH
            || specification.base_level != 0
            || specification.levels != 1
            || specification.base_layer != 0
            || specification.layers != 1
            || !specification
                .usage
                .contains(v::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT)
        {
            return Err(Error::Unsupported(
                "scene companion depth requires a whole 2D D32 attachment view".into(),
            ));
        }
        let key = (original, size);
        if let Some(&view) = resources.depths.get(&key) {
            return Ok(g::DepthTarget { view, clear: None });
        }
        let image = self.id()?;
        self.gpu
            .create_texture(
                image,
                &g::TextureSpec {
                    format: v::Format::D32_SFLOAT,
                    extent: v::Extent3D {
                        width: size[0],
                        height: size[1],
                        depth: 1,
                    },
                    levels: 1,
                    layers: 1,
                    kind: v::ImageType::TYPE_2D,
                    view_kind: v::ImageViewType::TYPE_2D,
                    usage: v::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
                        | v::ImageUsageFlags::TRANSFER_DST,
                    view_formats: &[],
                },
            )
            .map_err(Error::Renderer)?;
        resources.owned_images.push(image);
        let view = self.id()?;
        self.gpu
            .create_texture_view(
                view,
                image,
                &g::TextureView {
                    format: v::Format::D32_SFLOAT,
                    kind: v::ImageViewType::TYPE_2D,
                    aspect: v::ImageAspectFlags::DEPTH,
                    base_level: 0,
                    levels: 1,
                    base_layer: 0,
                    layers: 1,
                    components: v::ComponentMapping::default(),
                    usage: v::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT,
                },
            )
            .map_err(Error::Renderer)?;
        resources.owned_views.push(view);
        // The caller has proved depth/stencil effects disabled. The real D32
        // attachment still preserves the original PSO's format contract.
        self.gpu
            .clear_depth_stencil(view, Some(1.0), None)
            .map_err(Error::Renderer)?;
        resources.depths.insert(key, view);
        Ok(g::DepthTarget { view, clear: None })
    }

    pub(super) fn scene_private_image(
        &mut self,
        resources: &mut Resources,
        original: u64,
        format: v::Format,
        size: [u32; 2],
        aliases: &[v::Format],
    ) -> Result<u64, Error> {
        let mut formats = vec![format];
        for &alias in aliases {
            if !formats.contains(&alias) {
                formats.push(alias);
            }
        }
        if let Some(mapping) = resources.images.get(&original) {
            if mapping.format == format
                && mapping.size == size
                && !mapping.hdr
                && mapping.aliases == formats
                && resources.owned_images.contains(&mapping.image)
            {
                return Ok(mapping.image);
            }
        }
        let image = self.id()?;
        self.gpu
            .create_texture(
                image,
                &g::TextureSpec {
                    format,
                    extent: v::Extent3D {
                        width: size[0],
                        height: size[1],
                        depth: 1,
                    },
                    levels: 1,
                    layers: 1,
                    kind: v::ImageType::TYPE_2D,
                    view_kind: v::ImageViewType::TYPE_2D,
                    usage: v::ImageUsageFlags::SAMPLED
                        | v::ImageUsageFlags::STORAGE
                        | v::ImageUsageFlags::COLOR_ATTACHMENT
                        | v::ImageUsageFlags::TRANSFER_SRC
                        | v::ImageUsageFlags::TRANSFER_DST,
                    view_formats: &formats,
                },
            )
            .map_err(Error::Renderer)?;
        resources.owned_images.push(image);
        let view = self.id()?;
        self.gpu
            .create_texture_view(
                view,
                image,
                &g::TextureView {
                    format,
                    kind: v::ImageViewType::TYPE_2D,
                    aspect: v::ImageAspectFlags::COLOR,
                    base_level: 0,
                    levels: 1,
                    base_layer: 0,
                    layers: 1,
                    components: v::ComponentMapping::default(),
                    usage: v::ImageUsageFlags::SAMPLED,
                },
            )
            .map_err(Error::Renderer)?;
        resources.owned_views.push(view);
        // Preserve zero-initialized tile edges, including RG16 and packed
        // aliases. Clear the actual base format, not a reinterpreting view.
        self.gpu
            .clear_color_uint(view, [0; 4])
            .map_err(Error::Renderer)?;
        resources.map_external(original, image, format, size, false);
        resources.images.get_mut(&original).unwrap().aliases = formats;
        Ok(image)
    }

    pub(super) fn scene_private_view(
        &mut self,
        resources: &mut Resources,
        original: u64,
    ) -> Result<Option<u64>, Error> {
        let Some((image, specification)) = self.textures.values().find_map(|texture| {
            texture
                .views
                .values()
                .find(|view| view.id == original)
                .map(|view| (texture.id, &view.specification))
        }) else {
            return Ok(None);
        };
        let Some(mapping) = resources.images.get(&image) else {
            return Ok(None);
        };
        let key = (original, mapping.image);
        if let Some(&view) = resources.views.get(&key) {
            return Ok(Some(view));
        }
        // These promoted images are a single 2D colour subresource. Never
        // silently narrow an array/mip view onto that private allocation.
        if specification.kind != v::ImageViewType::TYPE_2D
            || specification.aspect != v::ImageAspectFlags::COLOR
            || specification.base_level != 0
            || specification.levels != 1
            || specification.base_layer != 0
            || specification.layers != 1
        {
            return Err(Error::Unsupported(
                "scene promotion requires a whole single-subresource 2D view".into(),
            ));
        }
        let mut components = specification.components;
        if mapping.hdr {
            if specification.format != v::Format::B10G11R11_UFLOAT_PACK32
                || specification.usage != v::ImageUsageFlags::SAMPLED
                || mapping.format != v::Format::R16G16B16A16_SFLOAT
            {
                return Err(Error::Unsupported(
                    "FSR HDR replacement requires an original sampled B10 view".into(),
                ));
            }
            components = hdr_components(components);
        }
        let private_image = mapping.image;
        let private_specification = g::TextureView {
            format: if mapping.hdr {
                mapping.format
            } else {
                specification.format
            },
            kind: specification.kind,
            aspect: specification.aspect,
            base_level: specification.base_level,
            levels: specification.levels,
            base_layer: specification.base_layer,
            layers: specification.layers,
            components,
            usage: specification.usage,
        };
        let view = self.id()?;
        self.gpu
            .create_texture_view(view, private_image, &private_specification)
            .map_err(Error::Renderer)?;
        resources.owned_views.push(view);
        resources.views.insert(key, view);
        Ok(Some(view))
    }

    pub(super) fn scene_retire_resources(&mut self, mut resources: Resources) -> Result<(), Error> {
        // Logical removal delegates each real last-use boundary to Vulkan's
        // current/sealed/accepted image footprints, including failed work.
        while let Some(view) = resources.owned_views.last().copied() {
            self.gpu
                .destroy_texture_view(view)
                .map_err(Error::Renderer)?;
            resources.owned_views.pop();
        }
        while let Some(image) = resources.owned_images.last().copied() {
            self.gpu.destroy_texture(image).map_err(Error::Renderer)?;
            resources.owned_images.pop();
        }
        Ok(())
    }
}

pub(super) fn hdr_components(mapping: v::ComponentMapping) -> v::ComponentMapping {
    let identity = [
        v::ComponentSwizzle::R,
        v::ComponentSwizzle::G,
        v::ComponentSwizzle::B,
        v::ComponentSwizzle::A,
    ];
    let original = [mapping.r, mapping.g, mapping.b, mapping.a];
    let channels: [_; 4] = std::array::from_fn(|index| {
        let selected = if original[index] == v::ComponentSwizzle::IDENTITY {
            identity[index]
        } else {
            original[index]
        };
        if selected == v::ComponentSwizzle::A {
            v::ComponentSwizzle::ONE
        } else {
            selected
        }
    });
    v::ComponentMapping {
        r: channels[0],
        g: channels[1],
        b: channels[2],
        a: channels[3],
    }
}
