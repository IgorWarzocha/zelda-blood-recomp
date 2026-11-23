//! Ordered CPU capture uses the original byte and mapping owners. Only a
//! guarded range needs the ordered native import.
use super::*;
use crate::graphics::native_backend::Preparation;

impl PreparedTextureView {
    /// Freeze CPU input on the ordered actor. Native view creation may move
    /// only after the original seed/surface owns that observation.
    pub(in crate::graphics) fn admit_preparation(
        &self,
        device: &Preparation,
    ) -> Result<Option<u64>, BootFault> {
        let owner = &self.binding.owner;
        if !owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        let captured = {
            let mut image = owner.image.lock().map_err(fault)?;
            if image.surface.is_some()
                || image.initial.is_some()
                || image.captured.is_some()
                || owner.pool.source.is_none()
            {
                return Ok(None);
            }
            let _span = platform::frame_trace::Span::begin(
                "nvn_prepare_image_capture",
                format_args!("role=image_seed"),
            );
            self.binding.capture_cpu(device, &mut image)?
        };
        if !captured {
            // A GPU-owned input retains the exact import nomination; issue
            // owns its byte transfer and alias transaction.
            self.realize_prepared(device)?;
        }
        Ok(Some(self.binding.layout.size))
    }

    pub(in crate::graphics) fn realize_prepared(
        &self,
        device: &Preparation,
    ) -> Result<nvn::TextureView, BootFault> {
        if let Some(view) = self.realized.get() {
            return Ok(view.clone());
        }
        let view = self.binding.view_prepared(device, self.usage, &self.info)?;
        Ok(self.realized.get_or_init(|| view).clone())
    }

    pub(in crate::graphics) fn prepare_ordered_detached(
        &self,
        device: &Preparation,
    ) -> Result<bool, BootFault> {
        let owner = &self.binding.owner;
        if !owner.pool.is_live() {
            return Err(fault("NVN sampled image backing has retired"));
        }
        if self.usage != TextureUsage::Sampled || self.realized.get().is_some() {
            return Ok(false);
        }
        let mut image = owner.image.lock().map_err(fault)?;
        if image.surface.is_some() || image.initial.is_some() {
            return Ok(false);
        }
        if image.captured.is_some() || owner.pool.source.is_none() {
            return Ok(true);
        }
        let _span = platform::frame_trace::Span::begin(
            "nvn_prepare_image_capture",
            format_args!("role=image_sampled"),
        );
        Ok(self.binding.capture_cpu(device, &mut image)? && image.surface.is_none())
    }
}

impl TextureBinding {
    pub(in crate::graphics) fn surface_prepared(
        &self,
        device: &Preparation,
    ) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        let mut image = self.owner.image.lock().map_err(fault)?;
        if let Some(surface) = &image.surface {
            return Ok(surface.clone());
        }
        if image.initial.is_some() || image.captured.is_some() {
            return self.materialize(device, &mut image, false);
        }
        if let Some(surface) = self.lend_device_surface(device)? {
            image.surface = Some(surface.clone());
            return Ok(surface);
        }
        // This can nominate an exact guarded import but cannot execute it.
        // Only ordered issue acquires the original range and alias authority.
        device.cold_image("image_surface", |native| {
            self.materialize(native, &mut image, false)
        })
    }

    fn view_prepared(
        &self,
        device: &Preparation,
        usage: TextureUsage,
        info: &nvn::TextureViewInfo,
    ) -> Result<nvn::TextureView, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        let key = (self.view, usage, info.kind);
        if let Some(view) = self.owner.image.lock().map_err(fault)?.views.get(&key) {
            return Ok(view.clone());
        }
        let surface = self.surface_prepared(device)?;
        let view = device.texture_view(&surface, info.clone()).map_err(fault)?;
        let mut image = self.owner.image.lock().map_err(fault)?;
        Ok(image.views.entry(key).or_insert(view).clone())
    }
}
