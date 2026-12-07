//! Detached texture/view realization directly on `nvn::Preparation`, off `owners.gpu`.
use super::*;
use crate::graphics::native_backend::Preparation;

impl PreparedTextureView {
    pub(in crate::graphics) fn realize_prepared(
        &self,
        device: &Preparation,
    ) -> Result<nvn::TextureView, BootFault> {
        self.realize_on_preparation(device)
    }
}

impl TextureBinding {
    pub(in crate::graphics) fn surface_prepared(
        &self,
        device: &Preparation,
    ) -> Result<nvn::Surface, BootFault> {
        self.surface_on_preparation(device)
    }

    pub(super) fn surface_on_preparation(
        &self,
        device: &nvn::Preparation,
    ) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        let mut image = self.owner.image.lock().map_err(fault)?;
        self.materialize_on_preparation(device, &mut image, false)
    }

    pub(super) fn storage_surface_on_preparation(
        &self,
        device: &nvn::Preparation,
    ) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        self.mark_storage();
        let mut image = self.owner.image.lock().map_err(fault)?;
        self.materialize_storage_on_preparation(device, &mut image)
    }

    pub(super) fn view_on_preparation(
        &self,
        device: &nvn::Preparation,
        usage: TextureUsage,
        info: &nvn::TextureViewInfo,
    ) -> Result<nvn::TextureView, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        if usage == TextureUsage::Storage {
            self.mark_storage();
        }
        let key = (self.view, usage, info.kind);
        if let Some(view) = self.owner.image.lock().map_err(fault)?.views.get(&key) {
            return Ok(view.clone());
        }
        let surface = if usage == TextureUsage::Storage {
            self.storage_surface_on_preparation(device)?
        } else {
            self.surface_on_preparation(device)?
        };
        let view = device.texture_view(&surface, info.clone()).map_err(fault)?;
        let mut image = self.owner.image.lock().map_err(fault)?;
        Ok(image.views.entry(key).or_insert(view).clone())
    }
}
