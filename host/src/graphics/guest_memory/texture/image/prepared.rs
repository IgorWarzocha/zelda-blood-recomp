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

    pub(in crate::graphics) fn same_view(&self, other: &Self) -> bool {
        self.usage == other.usage && self.binding.same_descriptor(&other.binding)
    }

    /// Keep the original CPU acquisition cut; only creation and upload of
    /// the private image can move. Guarded input import remains eager.
    pub(in crate::graphics) fn prepare_ordered_sampled(
        &self,
        device: &nvn::Device,
    ) -> Result<bool, BootFault> {
        let owner = &self.binding.owner;
        if self.usage != TextureUsage::Sampled {
            return Ok(false);
        }
        if !owner.pool.is_live() {
            return Err(fault("NVN sampled image backing has retired"));
        }
        if self.realized.get().is_some() {
            return Ok(false);
        }
        let mut state = owner.image.lock().map_err(fault)?;
        if state.surface.is_some() || state.initial.is_some() {
            return Ok(false);
        }
        if owner.pool.source.is_none() {
            return Ok(true);
        }
        Ok(self.binding.capture_cpu(device, &mut state)? && state.surface.is_none())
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
