use super::*;

pub(in crate::graphics) struct PreparedTextureView {
    pub(super) binding: TextureBinding,
    pub(super) usage: TextureUsage,
    pub(super) info: nvn::TextureViewInfo,
    pub(in crate::graphics) extent: [u32; 2],
}

impl PreparedTextureView {
    pub(in crate::graphics) fn info(&self) -> &nvn::TextureViewInfo {
        &self.info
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
        self.binding.realize_view(device, self.usage, &self.info)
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
