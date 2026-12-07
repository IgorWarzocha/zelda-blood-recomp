use super::*;
use nvn::abi as vk;
use std::collections::HashMap;
mod detached;
mod initial;
mod prepared;
mod sampled_history;
pub(super) use initial::CpuSeed;
pub(in crate::graphics) use prepared::PreparedTextureView;
pub(super) use sampled_history::HistoryBudget;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(in crate::graphics) enum TextureUsage {
    Sampled,
    Rate,
    Storage,
    Attachment,
}

pub(super) struct State {
    initial: Option<Vec<u8>>,
    captured: Option<Arc<CpuSeed>>,
    surface: Option<nvn::Surface>,
    surface_has_storage: bool,
    storage_surface: Option<nvn::Surface>,
    views: HashMap<(View, TextureUsage, vk::ImageViewType), nvn::TextureView>,
}

impl State {
    pub fn new(initial: Option<Vec<u8>>) -> Self {
        Self {
            initial,
            captured: None,
            surface: None,
            surface_has_storage: false,
            storage_surface: None,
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

/// GFX12 keeps DCC on image stores. 1-sample non-3D color targets always
/// include `STORAGE` so one `VkImage` covers attachment and storage.
/// 3D color targets include it only when requested: RADV selects
/// `RADEON_SURF_VIEW_3D_AS_2D_ARRAY` only when storage is absent.
fn storage_usage(desc: &TexDesc, info: layout::FormatInfo, requested: bool) -> bool {
    if info.depth || info.stencil || info.block.width != 1 || desc.samples > 1 {
        return false;
    }
    desc.target != 2 || requested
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
    pub(in crate::graphics) fn present_storage_is_fixed(&self) -> bool {
        !self.owner.pool.is_virtual()
    }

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
        let info = layout::format_info(self.view_format()).map_err(fault)?;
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
            .filter(|s| s.has_contents())
            .or_else(|| image.storage_surface.as_ref().filter(|s| s.has_contents()))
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
        if usage == TextureUsage::Storage {
            self.mark_storage();
        }
        let info = self.view_info(usage)?;
        let base = layout::block_geometry(self.desc.format).map_err(fault)?;
        let view = layout::block_geometry(self.view_format()).map_err(fault)?;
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
            realized: Default::default(),
            extent: [w, h],
        })
    }

    fn realize_view(
        &self,
        device: &mut nvn::Device,
        usage: TextureUsage,
        info: &nvn::TextureViewInfo,
    ) -> Result<nvn::TextureView, BootFault> {
        if usage == TextureUsage::Storage {
            self.mark_storage();
        }
        let mut image = self.owner.image.lock().map_err(fault)?;
        let key = (self.view, usage, info.kind);
        if let Some(view) = image.views.get(&key) {
            return Ok(view.clone());
        }
        let surface = if usage == TextureUsage::Storage {
            self.materialize_storage(device, &mut image)?
        } else {
            self.materialize(device, &mut image, false)?
        };
        let view = device.texture_view(&surface, info.clone()).map_err(fault)?;
        image.views.insert(key, view.clone());
        Ok(view)
    }

    pub(super) fn storage_surface(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::Surface, BootFault> {
        self.mark_storage();
        let mut image = self.owner.image.lock().map_err(fault)?;
        self.materialize_storage(device, &mut image)
    }

    fn materialize_storage(
        &self,
        device: &mut nvn::Device,
        state: &mut State,
    ) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        if state.surface.is_none() {
            return self.materialize(device, state, false);
        }
        // A second image remains only for a 3D color target created without STORAGE.
        if let Some(surface) = &state.surface
            && (state.surface_has_storage || !self.records_storage(true)?)
        {
            return Ok(surface.clone());
        }
        if let Some(surface) = &state.storage_surface {
            return Ok(surface.clone());
        }
        let (native, _) = self.native_texture_with_storage(true)?;
        let key_witnesses = if self.owner.pool.source.is_none() {
            self.share_key_for(&device.preparation(), true)?
        } else {
            None
        };
        if let Some((key, _)) = &key_witnesses
            && let Some(sharing::Shared::Surface(hit)) =
                self.owner.shared.lock().map_err(fault)?.reuse(*key, None)
        {
            state.storage_surface = Some(hit.clone());
            return Ok(hit);
        }
        let surface = device.create_texture(native).map_err(fault)?;
        self.install_surface(&surface, false, None)?;
        if let Some((key, witnesses)) = key_witnesses {
            self.owner
                .shared
                .lock()
                .map_err(fault)?
                .install_device(key, witnesses, &surface);
        }
        state.storage_surface = Some(surface.clone());
        Ok(surface)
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
        let want_storage = self.is_storage();
        let (native, info) = self.native_texture_with_storage(want_storage)?;
        let created_storage = native.usage.contains(vk::ImageUsageFlags::STORAGE);
        let guarded = self.owner.pool.source.is_some()
            && state.initial.is_none()
            && !complete_overwrite
            && !self.capture_cpu(&device.preparation(), state)?;
        if let Some(surface) = &state.surface {
            return Ok(surface.clone());
        }
        let key_witnesses =
            if self.owner.pool.source.is_none() && !complete_overwrite && state.initial.is_none() {
                self.share_key_for(&device.preparation(), want_storage)?
            } else {
                None
            };
        if let Some((key, _)) = &key_witnesses
            && let Some(sharing::Shared::Surface(hit)) =
                self.owner.shared.lock().map_err(fault)?.reuse(*key, None)
        {
            state.surface = Some(hit.clone());
            state.surface_has_storage = created_storage;
            return Ok(hit);
        }
        let (surface, has_storage) = if let Some(captured) = &state.captured {
            // A later SDK overwrite still follows earlier sampled users of
            // this checked image. Keep their original CPU contents first.
            captured.realize(self, &device.preparation())?
        } else {
            let surface = match state.initial.as_deref() {
                Some(bytes) if !complete_overwrite => {
                    self.prepare_initial_surface(&device.preparation(), native, bytes, info)?
                }
                _ => device.create_texture(native).map_err(fault)?,
            };
            self.install_surface(&surface, guarded, None)?;
            (surface, created_storage)
        };
        if let Some((key, witnesses)) = key_witnesses {
            self.owner
                .shared
                .lock()
                .map_err(fault)?
                .install_device(key, witnesses, &surface);
        }
        state.initial = None;
        state.captured = None;
        state.surface = Some(surface.clone());
        state.surface_has_storage = has_storage;
        Ok(surface)
    }

    pub(super) fn native_texture_with_storage(
        &self,
        storage: bool,
    ) -> Result<(nvn::TextureInfo, layout::FormatInfo), BootFault> {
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
            if storage_usage(desc, info, storage) {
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
        Ok((native, info))
    }

    pub(super) fn records_storage(&self, requested: bool) -> Result<bool, BootFault> {
        let info = layout::format_info(self.desc.format).map_err(fault)?;
        Ok(storage_usage(&self.desc, info, requested))
    }

    fn install_surface(
        &self,
        surface: &nvn::Surface,
        guarded: bool,
        linear: Option<Arc<residency::LinearInput>>,
    ) -> Result<(), BootFault> {
        self.owner.registry.install(
            surface,
            self.desc,
            self.layout,
            self.storage,
            self.owner.pool.clone(),
            guarded,
            linear,
        )
    }
}

impl TextureBinding {
    pub(in crate::graphics) fn present_storage(&self) -> Result<nvn::ImageStorage, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN present texture backing has retired"));
        }
        if !self.owner.single_window_image || self.view != View::default() {
            return Err(unsupported("nvnQueuePresentTexture", "non-2D window image"));
        }
        Ok(nvn::ImageStorage {
            pool: self.owner.pool.serial,
            address: self.storage,
            bytes: self.layout.size,
        })
    }

    pub(in crate::graphics) fn present_source(&self) -> Result<nvn::Surface, BootFault> {
        self.present_storage()?;
        let image = self.owner.image.lock().map_err(fault)?;
        image
            .surface
            .as_ref()
            .filter(|s| s.has_contents())
            .cloned()
            .ok_or_else(|| {
                fault((
                    "NVN present has no real texture producer",
                    self.owner.serial,
                ))
            })
    }
}
