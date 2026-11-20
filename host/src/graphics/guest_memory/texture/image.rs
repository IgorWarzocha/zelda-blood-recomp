use super::*;
use nvn::abi as vk;
use std::collections::HashMap;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(in crate::graphics) enum TextureUsage {
    Sampled,
    Rate,
    Storage,
    Attachment,
}

pub(in crate::graphics) struct PreparedTextureView {
    binding: TextureBinding,
    usage: TextureUsage,
    info: nvn::TextureViewInfo,
    pub(in crate::graphics) extent: [u32; 2],
}

impl PreparedTextureView {
    pub(in crate::graphics) fn info(&self) -> &nvn::TextureViewInfo {
        &self.info
    }

    pub(in crate::graphics) fn realize(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::TextureView, BootFault> {
        self.binding.realize_view(device, self.usage, &self.info)
    }
}

pub(super) struct State {
    initial: Option<Vec<u8>>,
    surface: Option<nvn::Surface>,
    views: HashMap<(View, TextureUsage), nvn::TextureView>,
}

impl State {
    pub fn new(initial: Option<Vec<u8>>) -> Self {
        Self {
            initial,
            surface: None,
            views: HashMap::new(),
        }
    }
}

impl Textures {
    pub(in crate::graphics::guest_memory) fn live_surface_ids(
        &self,
    ) -> Result<std::collections::HashSet<u64>, BootFault> {
        let mut ids = std::collections::HashSet::new();
        for owner in self.objects.values() {
            if let Some(surface) = &owner.image.lock().map_err(fault)?.surface {
                ids.insert(surface.identity());
            }
        }
        Ok(ids)
    }
}

fn shape(target: u32) -> Result<(vk::ImageType, vk::ImageViewType), BootFault> {
    Ok(match target {
        0 => (vk::ImageType::TYPE_1D, vk::ImageViewType::TYPE_1D),
        1 | 5 | 7 => (vk::ImageType::TYPE_2D, vk::ImageViewType::TYPE_2D),
        2 => (vk::ImageType::TYPE_3D, vk::ImageViewType::TYPE_3D),
        3 => (vk::ImageType::TYPE_1D, vk::ImageViewType::TYPE_1D_ARRAY),
        4 | 6 => (vk::ImageType::TYPE_2D, vk::ImageViewType::TYPE_2D_ARRAY),
        8 => (vk::ImageType::TYPE_2D, vk::ImageViewType::CUBE),
        9 => (vk::ImageType::TYPE_2D, vk::ImageViewType::CUBE_ARRAY),
        _ => return Err(unsupported("nvnTexture", format!("image target {target}"))),
    })
}

fn extent(desc: &TexDesc, level: u32) -> [u32; 3] {
    let dim = |n: u32| (n >> level).max(1);
    [
        dim(desc.width),
        if matches!(desc.target, 0 | 3) {
            1
        } else {
            dim(desc.height)
        },
        if desc.target == 2 { dim(desc.depth) } else { 1 },
    ]
}

fn aspect(info: layout::FormatInfo) -> vk::ImageAspectFlags {
    let mut result = vk::ImageAspectFlags::empty();
    if info.depth {
        result |= vk::ImageAspectFlags::DEPTH;
    }
    if info.stencil {
        result |= vk::ImageAspectFlags::STENCIL;
    }
    if result.is_empty() {
        vk::ImageAspectFlags::COLOR
    } else {
        result
    }
}

fn swizzle(
    info: layout::FormatInfo,
    selectors: [u8; 4],
) -> Result<[vk::ComponentSwizzle; 4], BootFault> {
    let mut channels = info.swizzle;
    if info.alpha_one || info.expand_rgb {
        channels[3] = vk::ComponentSwizzle::ONE;
    }
    let mut components = [vk::ComponentSwizzle::IDENTITY; 4];
    for (out, selector) in components.iter_mut().zip(selectors) {
        *out = match selector {
            0 => vk::ComponentSwizzle::ZERO,
            1 => vk::ComponentSwizzle::ONE,
            2..=5 => channels[usize::from(selector - 2)],
            _ => return Err(fault(("NVN texture swizzle selector", selector))),
        };
    }
    Ok(components)
}

impl TextureBinding {
    pub(in crate::graphics) fn descriptor_target(&self) -> u32 {
        self.view.target(self.desc.target)
    }

    pub(in crate::graphics) fn view_info(
        &self,
        usage: TextureUsage,
    ) -> Result<nvn::TextureViewInfo, BootFault> {
        let desc = &self.desc;
        let target = self.descriptor_target();
        let (_, kind) = shape(target)?;
        let info = layout::format_info(self.view.format(desc.format)).map_err(fault)?;
        let mut aspects = aspect(info);
        if info.depth && info.stencil && usage != TextureUsage::Attachment {
            aspects = if self.view.depth_stencil(self.owner.depth_stencil) == 1 {
                vk::ImageAspectFlags::STENCIL
            } else {
                vk::ImageAspectFlags::DEPTH
            };
        }
        let levels = self.view.levels(
            desc.level_count(),
            u32::from(usage != TextureUsage::Sampled),
        )?;
        let layers =
            self.view
                .layers(if desc.target == 2 && usage == TextureUsage::Attachment {
                    extent(desc, levels.start)[2]
                } else {
                    self.layout.layers
                })?;
        let swizzle = if usage == TextureUsage::Sampled {
            swizzle(info, self.view.swizzle(self.owner.swizzle))?
        } else {
            [vk::ComponentSwizzle::IDENTITY; 4]
        };
        // NVN attachment layers of a volume name depth slices at this mip.
        // A Vulkan 3D view can sample the volume but cannot render to a slice.
        let kind = if usage == TextureUsage::Rate
            && matches!(
                kind,
                vk::ImageViewType::TYPE_2D | vk::ImageViewType::TYPE_2D_ARRAY
            )
            && layers.len() == 1
        {
            vk::ImageViewType::TYPE_2D
        } else if desc.target == 2 && usage == TextureUsage::Attachment {
            if layers.len() == 1 {
                vk::ImageViewType::TYPE_2D
            } else {
                vk::ImageViewType::TYPE_2D_ARRAY
            }
        } else {
            kind
        };
        let usage = match usage {
            TextureUsage::Sampled | TextureUsage::Rate => vk::ImageUsageFlags::SAMPLED,
            TextureUsage::Storage => vk::ImageUsageFlags::STORAGE,
            TextureUsage::Attachment if info.depth || info.stencil => {
                vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT
            }
            TextureUsage::Attachment => vk::ImageUsageFlags::COLOR_ATTACHMENT,
        };
        Ok(nvn::TextureViewInfo {
            format: info.format,
            kind,
            aspects,
            levels,
            layers,
            swizzle,
            usage,
        })
    }

    pub(in crate::graphics) fn surface(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::Surface, BootFault> {
        let mut image = self.owner.image.lock().map_err(fault)?;
        self.materialize(device, &mut image, false)
    }

    pub(super) fn written_surface(&self) -> Result<Option<nvn::Surface>, BootFault> {
        let image = self.owner.image.lock().map_err(fault)?;
        Ok(image
            .surface
            .as_ref()
            .filter(|s| s.last_write_value().is_some())
            .cloned())
    }

    pub(in crate::graphics) fn texel_destination(
        &self,
        device: &mut nvn::Device,
        complete_overwrite: bool,
    ) -> Result<nvn::Surface, BootFault> {
        let mut image = self.owner.image.lock().map_err(fault)?;
        if !complete_overwrite
            && image.surface.is_none()
            && image.initial.is_none()
            && self.owner.pool.source.is_none()
        {
            return Err(unsupported(
                "nvnTextureWriteTexels",
                "partial initial texels of GPU-only storage",
            ));
        }
        self.materialize(device, &mut image, complete_overwrite)
    }

    pub(in crate::graphics) fn prepare_view(
        &self,
        usage: TextureUsage,
    ) -> Result<PreparedTextureView, BootFault> {
        let info = self.view_info(usage)?;
        let base = layout::block_geometry(self.desc.format).map_err(fault)?;
        let view = layout::block_geometry(self.view.format(self.desc.format)).map_err(fault)?;
        let [mut w, mut h, _] = extent(&self.desc, info.levels.start);
        if base.width > 1 && view.width == 1 {
            if base.bytes != view.bytes || info.levels.len() != 1 || info.layers.len() != 1 {
                return Err(fault(
                    "raw compressed block view requires equal byte width and one subresource",
                ));
            }
            w = w.div_ceil(base.width);
            h = h.div_ceil(base.height);
        }
        Ok(PreparedTextureView {
            binding: self.clone(),
            usage,
            info,
            extent: [w, h],
        })
    }

    fn realize_view(
        &self,
        device: &mut nvn::Device,
        usage: TextureUsage,
        info: &nvn::TextureViewInfo,
    ) -> Result<nvn::TextureView, BootFault> {
        let mut image = self.owner.image.lock().map_err(fault)?;
        if let Some(view) = image.views.get(&(self.view, usage)) {
            return Ok(view.clone());
        }
        let surface = self.materialize(device, &mut image, false)?;
        let view = device.texture_view(&surface, info.clone()).map_err(fault)?;
        image.views.insert((self.view, usage), view.clone());
        Ok(view)
    }

    fn materialize(
        &self,
        device: &mut nvn::Device,
        state: &mut State,
        complete_overwrite: bool,
    ) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        if let Some(surface) = &state.surface {
            return Ok(surface.clone());
        }
        let desc = &self.desc;
        let info = layout::format_info(desc.format).map_err(fault)?;
        let (kind, _) = shape(desc.target)?;
        let mut flags = vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE;
        if matches!(desc.target, 8 | 9) {
            flags |= vk::ImageCreateFlags::CUBE_COMPATIBLE;
        }
        if desc.target == 2 {
            flags |= vk::ImageCreateFlags::TYPE_2D_ARRAY_COMPATIBLE;
        }
        let mut usage = vk::ImageUsageFlags::SAMPLED
            | vk::ImageUsageFlags::TRANSFER_SRC
            | vk::ImageUsageFlags::TRANSFER_DST;
        if info.depth || info.stencil {
            usage |= vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT;
        } else if info.block.width == 1 {
            usage |= vk::ImageUsageFlags::COLOR_ATTACHMENT;
            if desc.samples <= 1 {
                usage |= vk::ImageUsageFlags::STORAGE;
            }
        }
        let native = nvn::TextureInfo {
            format: info.format,
            kind,
            extent: extent(desc, 0),
            levels: desc.level_count(),
            layers: self.layout.layers,
            samples: desc.samples.max(1),
            usage,
            flags,
        };
        let key = if !complete_overwrite && state.initial.is_none() {
            self.share_key(device)?
        } else {
            None
        };
        let mut seed = None;
        let mut guarded = false;
        let initial = if complete_overwrite {
            None
        } else if let Some(bytes) = &state.initial {
            Some(std::borrow::Cow::Borrowed(bytes.as_slice()))
        } else if let Some(source) = self.owner.pool.source {
            let base = source + (self.storage - self.owner.pool.address);
            let size = self.layout.size;
            let mut memory = self
                .owner
                .space
                .lock()
                .map_err(|_| BootFault::Poisoned { what: "memory" })?;
            guarded = memory.cpu_guard().is_some_and(|g| g.overlaps(base, size));
            if guarded {
                None
            } else {
                if let Some(key) = key {
                    let hit = self
                        .owner
                        .shared
                        .lock()
                        .map_err(fault)?
                        .reuse(key, Some(&mut memory))?;
                    if let Some(hit) = hit {
                        state.surface = Some(hit.clone());
                        return Ok(hit);
                    }
                    seed = memory
                        .cpu_source_stamp(memory::GuestAddr::new(base), size)
                        .map_err(|detail| BootFault::Memory { detail })?
                        .map(sharing::Seed::Cpu);
                }
                let mut bytes = vec![0; length(size)?];
                memory
                    .read(memory::GuestAddr::new(base), &mut bytes)
                    .map_err(|detail| BootFault::Memory { detail })?;
                Some(std::borrow::Cow::Owned(bytes))
            }
        } else {
            if let Some(key) = key {
                let hit = self.owner.shared.lock().map_err(fault)?.reuse(key, None)?;
                if let Some(hit) = hit {
                    state.surface = Some(hit.clone());
                    return Ok(hit);
                }
                seed = Some(sharing::Seed::Device);
            }
            None
        };
        let surface = device.create_texture(native).map_err(fault)?;
        if let Some(bytes) = initial {
            self.upload(device, &surface, &bytes, info)?;
        }
        self.owner.registry.install(
            &surface,
            self.desc,
            self.layout,
            self.storage,
            self.owner.pool.clone(),
            guarded,
        )?;
        if let (Some(key), Some(seed)) = (key, seed) {
            self.owner
                .shared
                .lock()
                .map_err(fault)?
                .install(key, &surface, seed);
        }
        state.initial = None;
        state.surface = Some(surface.clone());
        Ok(surface)
    }

    fn upload(
        &self,
        device: &mut nvn::Device,
        surface: &nvn::Surface,
        packed: &[u8],
        info: layout::FormatInfo,
    ) -> Result<(), BootFault> {
        let desc = &self.desc;
        if desc.samples > 1 {
            return Err(unsupported("nvnTexture", "multisample CPU upload"));
        }
        if info.depth && info.stencil {
            return Err(unsupported("nvnTexture", "packed depth/stencil CPU upload"));
        }
        let mut subresources = Vec::new();
        for layer in 0..self.layout.layers {
            for level in 0..desc.level_count() {
                let g = self
                    .layout
                    .level_geometry(desc, level, layer)
                    .map_err(fault)?;
                let n = u64::from(g.row_bytes) * u64::from(g.rows) * u64::from(g.slices);
                let mut bytes = vec![0; length(n)?];
                self.layout
                    .detile(desc, level, layer, packed, &mut bytes, g.row_bytes as usize)
                    .map_err(fault)?;
                if info.expand_rgb {
                    let n = info.block.bytes as usize;
                    let mut converted = Vec::with_capacity(bytes.len() / n * (n + n / 3));
                    for texel in bytes.chunks_exact(n) {
                        converted.extend_from_slice(texel);
                        converted.extend_from_slice(&[0; 4][..n / 3]);
                    }
                    bytes = converted;
                } else if info.conversion == layout::Conversion::Depth24ToFloat {
                    for texel in bytes.chunks_exact_mut(4) {
                        let bits = u32_at(texel, 0) & 0x00ff_ffff;
                        texel.copy_from_slice(&(bits as f32 / 16_777_215.0).to_le_bytes());
                    }
                }
                subresources.push((layer, level, bytes));
            }
        }
        let uploads: Vec<_> = subresources
            .iter()
            .map(|(layer, level, bytes)| nvn::TextureUpload {
                level: *level,
                layer: *layer,
                extent: extent(desc, *level),
                aspects: aspect(info),
                bytes,
            })
            .collect();
        device.upload_texture(surface, &uploads).map_err(fault)?;
        Ok(())
    }
}

impl TextureBinding {
    pub(in crate::graphics) fn present_source(&self) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN present texture backing has retired"));
        }
        if !self.owner.single_window_image || self.view != View::default() {
            return Err(unsupported("nvnQueuePresentTexture", "non-2D window image"));
        }
        let image = self.owner.image.lock().map_err(fault)?;
        image
            .surface
            .as_ref()
            .filter(|s| s.last_write_value().is_some())
            .cloned()
            .ok_or_else(|| {
                fault((
                    "NVN present has no real texture producer",
                    self.owner.serial,
                ))
            })
    }
}
