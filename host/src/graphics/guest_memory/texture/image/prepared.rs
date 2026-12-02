use super::*;

pub(in crate::graphics) struct PreparedTextureView {
    pub(super) binding: TextureBinding,
    pub(super) usage: TextureUsage,
    pub(super) info: nvn::TextureViewInfo,
    pub(super) realized: std::sync::OnceLock<nvn::TextureView>,
    pub(in crate::graphics) extent: [u32; 2],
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
        })
    }

    pub(in crate::graphics) fn realize(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::TextureView, BootFault> {
        if let Some(view) = self.realized.get() {
            return Ok(view.clone());
        }
        // The texture incarnation never replaces an installed view. A receipt
        // doesn't authorize selection: the descriptor generation still does.
        let view = self.binding.realize_view(device, self.usage, &self.info)?;
        Ok(self.realized.get_or_init(|| view).clone())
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
