use super::*;

pub(in crate::graphics) struct PreparedTextureView {
    pub(super) binding: TextureBinding,
    pub(super) usage: TextureUsage,
    pub(super) info: nvn::TextureViewInfo,
    pub(super) realized: std::sync::OnceLock<nvn::TextureView>,
    pub(in crate::graphics) extent: [u32; 2],
    pub(super) published: std::sync::atomic::AtomicBool,
}

impl PreparedTextureView {
    pub(in crate::graphics) fn info(&self) -> &nvn::TextureViewInfo {
        &self.info
    }

    /// TXQ's first three components at view-relative LOD zero.
    pub(in crate::graphics) fn query_lod0(&self) -> [u32; 3] {
        use nvn::abi::ImageViewType as V;
        let [w, h] = self.extent;
        let layers = self.info.layers.len() as u32;
        match self.info.kind {
            V::TYPE_1D => [w, 1, 1],
            V::TYPE_1D_ARRAY => [w, layers, 1],
            V::TYPE_2D | V::CUBE => [w, h, 1],
            V::TYPE_2D_ARRAY => [w, h, layers],
            V::CUBE_ARRAY => [w, h, layers / 6],
            V::TYPE_3D => [w, h, extent(&self.binding.desc, self.info.levels.start)[2]],
            _ => unreachable!("sampled view already checked"),
        }
    }

    /// Inspect an existing native product without acquiring input or realizing
    /// a new view. Captured rows retain this exact original view owner.
    pub(in crate::graphics) fn matches_sampled(&self, row: &nvn::SampledRow) -> bool {
        match row {
            nvn::SampledRow::Captured(image) => {
                std::ptr::addr_eq(self as *const Self, Arc::as_ptr(image))
            }
            nvn::SampledRow::Ready(view) => {
                self.realized.get().is_some_and(|own| own.same_view(view))
            }
        }
    }

    pub(in crate::graphics) fn same_view(&self, other: &Self) -> bool {
        self.usage == other.usage
            && self.info.kind == other.info.kind
            && self.binding.same_descriptor(&other.binding)
    }

    pub(in crate::graphics) fn sampled_array_view(&self) -> Option<Self> {
        if self.usage != TextureUsage::Sampled
            || self.info.kind != vk::ImageViewType::TYPE_2D
            || self.info.layers.len() != 1
        {
            return None;
        }
        // A sampled 2D array declaration can name a one-layer 2D image.
        // Keep its format, swizzle and full guest-selected subresource range.
        let mut info = self.info.clone();
        info.kind = vk::ImageViewType::TYPE_2D_ARRAY;
        Some(Self {
            binding: self.binding.clone(),
            usage: self.usage,
            info,
            realized: Default::default(),
            extent: self.extent,
            published: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(in crate::graphics) fn realize(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::TextureView, BootFault> {
        if let Some(view) = self.realized.get() {
            publish_direct(self, view, device)?;
            return Ok(view.clone());
        }
        // The texture incarnation never replaces an installed view. A receipt
        // doesn't authorize selection: the descriptor generation still does.
        let view = self.binding.realize_view(device, self.usage, &self.info)?;
        let view = self.realized.get_or_init(|| view).clone();
        publish_direct(self, &view, device)?;
        if let Some(array) = self.sampled_array_view() {
            let _ = array.realize(device)?;
        }
        Ok(view)
    }
}

trait DirectSlot {
    fn place_image(
        &self,
        index: u32,
        view: &nvn::TextureView,
        storage: bool,
    ) -> Result<(), nvn::Error>;
    fn sideband(&self, sampler: bool, base: u32, bytes: u64) -> Result<u64, nvn::Error>;
    fn sideband_write(
        &self,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), nvn::Error>;
}

impl DirectSlot for nvn::Device {
    fn place_image(
        &self,
        index: u32,
        view: &nvn::TextureView,
        storage: bool,
    ) -> Result<(), nvn::Error> {
        self.place_direct_image(index, view, storage)
    }
    fn sideband(&self, sampler: bool, base: u32, bytes: u64) -> Result<u64, nvn::Error> {
        self.direct_sideband(sampler, base, bytes)
    }
    fn sideband_write(
        &self,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), nvn::Error> {
        self.direct_sideband_write(sampler, base, offset, bytes)
    }
}

impl DirectSlot for nvn::Preparation {
    fn place_image(
        &self,
        index: u32,
        view: &nvn::TextureView,
        storage: bool,
    ) -> Result<(), nvn::Error> {
        self.place_direct_image(index, view, storage)
    }
    fn sideband(&self, sampler: bool, base: u32, bytes: u64) -> Result<u64, nvn::Error> {
        self.direct_sideband(sampler, base, bytes)
    }
    fn sideband_write(
        &self,
        sampler: bool,
        base: u32,
        offset: u64,
        bytes: &[u8],
    ) -> Result<(), nvn::Error> {
        self.direct_sideband_write(sampler, base, offset, bytes)
    }
}

pub(super) fn publish_direct(
    view: &PreparedTextureView,
    native: &nvn::TextureView,
    device: &impl DirectSlot,
) -> Result<(), BootFault> {
    use std::sync::atomic::Ordering::Acquire;
    if view.published.load(Acquire) {
        return Ok(());
    }
    let Some((base, count, tic)) = view.binding.direct_ids() else {
        return Ok(());
    };
    if tic >= count {
        return Ok(());
    }
    let storage = view.usage == TextureUsage::Storage;
    let arrayed = matches!(
        view.info.kind,
        vk::ImageViewType::TYPE_1D_ARRAY
            | vk::ImageViewType::TYPE_2D_ARRAY
            | vk::ImageViewType::CUBE_ARRAY
    );
    let slice = if storage { 2 } else if arrayed { 1 } else { 0 };
    device
        .place_image(base + slice * count + tic, native, storage)
        .map_err(fault)?;
    if !storage {
        let bytes = encode_tic_meta(&view.info, view.query_lod0());
        device
            .sideband(false, base, u64::from(count) * 16)
            .map_err(fault)?;
        device
            .sideband_write(false, base, u64::from(tic) * 16, &bytes)
            .map_err(fault)?;
    }
    view.published
        .store(true, std::sync::atomic::Ordering::Release);
    Ok(())
}

pub(in crate::graphics) fn encode_tic_meta(
    info: &nvn::TextureViewInfo,
    extent: [u32; 3],
) -> [u8; 16] {
    let [w, h, d] = extent;
    let levels = (info.levels.len() as u32).min(15);
    let swizzle = info
        .swizzle
        .into_iter()
        .enumerate()
        .fold(0u32, |bits, (i, component)| {
            let code = match component {
                vk::ComponentSwizzle::ZERO => 0,
                vk::ComponentSwizzle::ONE => 1,
                vk::ComponentSwizzle::R => 2,
                vk::ComponentSwizzle::G => 3,
                vk::ComponentSwizzle::B => 4,
                vk::ComponentSwizzle::A => 5,
                _ => 2 + i as u32,
            };
            bits | (code << (i * 3))
        });
    let shape = match info.kind {
        vk::ImageViewType::TYPE_1D | vk::ImageViewType::TYPE_1D_ARRAY => 0u32,
        vk::ImageViewType::TYPE_2D | vk::ImageViewType::TYPE_2D_ARRAY => 1u32,
        vk::ImageViewType::TYPE_3D => 2u32,
        vk::ImageViewType::CUBE | vk::ImageViewType::CUBE_ARRAY => 3u32,
        _ => 4u32,
    };
    let scalar = meta_scalar(info.format, info.aspects);
    let tag = 1 | (shape << 1) | (scalar << 8) | (swizzle << 16) | (levels << 28);
    let words = [tag, w, h, d];
    let mut bytes = [0u8; 16];
    for (i, word) in words.into_iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    bytes
}

pub(super) fn publish_direct_prepared(
    view: &PreparedTextureView,
    native: &nvn::TextureView,
    device: &nvn::Preparation,
) -> Result<(), BootFault> {
    publish_direct(view, native, device)
}

/// `tic_meta` bits 8..15. Float is 0, Uint is 1, Sint is 2.
fn meta_scalar(format: nvn::abi::Format, aspects: vk::ImageAspectFlags) -> u32 {
    if aspects == vk::ImageAspectFlags::STENCIL {
        return 1;
    }
    use nvn::abi::Format as F;
    match format {
        F::S8_UINT
        | F::R8_UINT
        | F::R8G8_UINT
        | F::R8G8B8_UINT
        | F::B8G8R8_UINT
        | F::R8G8B8A8_UINT
        | F::B8G8R8A8_UINT
        | F::A8B8G8R8_UINT_PACK32
        | F::R16_UINT
        | F::R16G16_UINT
        | F::R16G16B16_UINT
        | F::R16G16B16A16_UINT
        | F::R32_UINT
        | F::R32G32_UINT
        | F::R32G32B32_UINT
        | F::R32G32B32A32_UINT
        | F::A2B10G10R10_UINT_PACK32
        | F::A2R10G10B10_UINT_PACK32 => 1,
        F::R8_SINT
        | F::R8G8_SINT
        | F::R8G8B8_SINT
        | F::B8G8R8_SINT
        | F::R8G8B8A8_SINT
        | F::B8G8R8A8_SINT
        | F::A8B8G8R8_SINT_PACK32
        | F::R16_SINT
        | F::R16G16_SINT
        | F::R16G16B16_SINT
        | F::R16G16B16A16_SINT
        | F::R32_SINT
        | F::R32G32_SINT
        | F::R32G32B32_SINT
        | F::R32G32B32A32_SINT
        | F::A2B10G10R10_SINT_PACK32
        | F::A2R10G10B10_SINT_PACK32 => 2,
        _ => 0,
    }
}

impl nvn::SampledImage for PreparedTextureView {
    fn ready_view(&self) -> Option<nvn::TextureView> {
        if self.usage != TextureUsage::Sampled {
            return None;
        }
        self.realized.get().cloned()
    }

    fn storage(&self) -> nvn::ImageStorage {
        nvn::ImageStorage {
            pool: self.binding.owner.pool.serial,
            address: self.binding.storage,
            bytes: self.binding.layout.size,
        }
    }

    fn realize(&self, device: &mut nvn::Device) -> Result<nvn::TextureView, nvn::Error> {
        let resource = |e: BootFault| nvn::Error::Resource(format!("{e:?}"));
        let ready = {
            let owner = &self.binding.owner;
            let state = owner.image.lock().map_err(fault).map_err(resource)?;
            self.usage == TextureUsage::Sampled
                && (state.surface.is_some()
                    || state.captured.is_some()
                    || (owner.pool.source.is_none() && state.initial.is_none()))
        };
        if !ready {
            return Err(nvn::Error::Invalid(
                "ordered sampled view needs input capture",
            ));
        }
        self.realize(device).map_err(resource)
    }
}
