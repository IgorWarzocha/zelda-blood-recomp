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

    /// Private initialization can submit an upload; CPU backing can require
    /// guarded input import. Neither belongs inside an ordered alias cut.
    pub(in crate::graphics) fn can_defer_sampled(&self) -> Result<bool, BootFault> {
        Ok(self.usage == TextureUsage::Sampled
            && self.binding.owner.pool.source.is_none()
            && self
                .binding
                .owner
                .image
                .lock()
                .map_err(fault)?
                .initial
                .is_none())
    }

    pub(in crate::graphics) fn realize(
        &self,
        device: &mut nvn::Device,
    ) -> Result<nvn::TextureView, BootFault> {
        self.binding.realize_view(device, self.usage, &self.info)
    }
}

impl nvn::SampledImage for PreparedTextureView {
    fn realize(&self, device: &mut nvn::Device) -> Result<nvn::TextureView, nvn::Error> {
        let resource = |e: BootFault| nvn::Error::Resource(format!("{e:?}"));
        if !self.can_defer_sampled().map_err(resource)? {
            return Err(nvn::Error::Invalid(
                "ordered sampled view needs input capture",
            ));
        }
        self.realize(device).map_err(resource)
    }
}
