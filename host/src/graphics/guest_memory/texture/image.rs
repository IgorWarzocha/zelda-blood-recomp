use super::*;
use nvn::abi as vk;
use std::collections::HashMap;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(in crate::graphics) enum TextureUsage {
    Sampled,
    Storage,
    Attachment,
}

pub(in crate::graphics) struct PreparedTextureView {
    binding: TextureBinding,
    usage: TextureUsage,
    info: nvn::TextureViewInfo,
}

impl PreparedTextureView {
    pub(in crate::graphics) fn info(&self) -> &nvn::TextureViewInfo {
        &self.info
    }

    pub(in crate::graphics) fn realize(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::TextureView, BootFault> {
        self.binding
            .realize_view(device, self.usage, Some(&self.info))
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
        let usage = match usage {
            TextureUsage::Sampled => vk::ImageUsageFlags::SAMPLED,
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

    pub(in crate::graphics) fn present_source(&self) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN present texture backing has retired"));
        }
        let image = self.owner.image.lock().map_err(fault)?;
        if !matches!(self.desc.target, 1 | 7)
            || self.desc.samples > 1
            || self.desc.level_count() != 1
            || self.layout.layers != 1
        {
            return Err(unsupported("nvnQueuePresentTexture", "non-2D window image"));
        }
        let surface = image
            .surface
            .as_ref()
            .filter(|s| s.last_write_value().is_some())
            .ok_or_else(|| {
                fault((
                    "NVN present has no real texture producer",
                    self.owner.serial,
                ))
            })?;
        Ok(surface.clone())
    }

    pub(in crate::graphics) fn native_view(
        &self,
        device: &mut nvn::Device,
        usage: TextureUsage,
    ) -> Result<nvn::TextureView, BootFault> {
        self.realize_view(device, usage, None)
    }

    pub(in crate::graphics) fn prepare_view(
        &self,
        usage: TextureUsage,
    ) -> Result<PreparedTextureView, BootFault> {
        Ok(PreparedTextureView {
            binding: self.clone(),
            usage,
            info: self.view_info(usage)?,
        })
    }

    fn realize_view(
        &self,
        device: &mut nvn::Device,
        usage: TextureUsage,
        info: Option<&nvn::TextureViewInfo>,
    ) -> Result<nvn::TextureView, BootFault> {
        let mut image = self.owner.image.lock().map_err(fault)?;
        if let Some(view) = image.views.get(&(self.view, usage)) {
            return Ok(view.clone());
        }
        let info = match info {
            Some(info) => info.clone(),
            None => self.view_info(usage)?,
        };
        let surface = self.materialize(device, &mut image, false)?;
        let view = device.texture_view(&surface, info).map_err(fault)?;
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
        let surface = device
            .create_texture(nvn::TextureInfo {
                format: info.format,
                kind,
                extent: extent(desc, 0),
                levels: desc.level_count(),
                layers: self.layout.layers,
                samples: desc.samples.max(1),
                usage,
                flags,
            })
            .map_err(fault)?;
        let initial = if complete_overwrite {
            None
        } else if let Some(bytes) = &state.initial {
            Some(std::borrow::Cow::Borrowed(bytes.as_slice()))
        } else if let Some(source) = self.owner.pool.source {
            let base = source + (self.storage - self.owner.pool.address);
            Some(std::borrow::Cow::Owned(super::super::super::read(
                base,
                length(self.layout.size)?,
            )?))
        } else {
            None
        };
        if let Some(bytes) = initial {
            self.upload(device, &surface, &bytes, info)?;
        }
        self.owner.registry.install(
            &surface,
            self.desc,
            self.layout,
            self.storage,
            self.owner.pool.clone(),
        )?;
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
