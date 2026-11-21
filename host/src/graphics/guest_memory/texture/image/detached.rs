//! Warm image/view work needs only retained owners. Cold source acquisition
//! remains under the live device so it keeps the original coherency cut.
use super::*;
use crate::graphics::native_backend::Preparation;

impl PreparedTextureView {
    /// Freeze CPU input on the ordered actor. Native view creation may move
    /// only after the original seed/surface owns that observation.
    pub(in crate::graphics) fn admit_preparation(
        &self,
        device: &Preparation,
    ) -> Result<(), BootFault> {
        let owner = &self.binding.owner;
        if !owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        {
            let image = owner.image.lock().map_err(fault)?;
            if image.surface.is_some()
                || image.initial.is_some()
                || image.captured.is_some()
                || owner.pool.source.is_none()
            {
                return Ok(());
            }
        }
        let captured = device.cold_image("image_seed", |native| {
            let mut image = owner.image.lock().map_err(fault)?;
            self.binding.capture_cpu(native, &mut image)
        })?;
        if !captured {
            // A GPU-owned input retains the original eager import transaction.
            self.realize_prepared(device)?;
        }
        Ok(())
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
        {
            let image = owner.image.lock().map_err(fault)?;
            if image.surface.is_some() || image.initial.is_some() {
                return Ok(false);
            }
            // capture_cpu returns true for this same retained seed without
            // reading guest memory or renewing CPU authority. Its later
            // realization consumes the original bytes under the issue owner.
            if image.captured.is_some() {
                return Ok(true);
            }
            if owner.pool.source.is_none() {
                return Ok(true);
            }
        }
        device.cold_image("image_sampled", |native| {
            self.prepare_ordered_sampled(native)
        })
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
        {
            let mut image = self.owner.image.lock().map_err(fault)?;
            if let Some(surface) = self.retained_surface(device, &mut image)? {
                return Ok(surface);
            }
        }
        device.cold_image("image_surface", |native| self.surface(native))
    }

    fn retained_surface(
        &self,
        device: &Preparation,
        image: &mut State,
    ) -> Result<Option<nvn::Surface>, BootFault> {
        if let Some(surface) = &image.surface {
            return Ok(Some(surface.clone()));
        }
        if image.initial.is_some() || image.captured.is_some() {
            return Ok(None);
        }
        // Follow the existing image -> shared-cache lock order. The metadata
        // lease excludes packaged initialization and pool retirement; the cache
        // still qualifies its external epoch and original weak surface owner.
        let surface = self.lend_device_surface(device)?;
        image.surface = surface.clone();
        Ok(surface)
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
        let surface = {
            let mut image = self.owner.image.lock().map_err(fault)?;
            if let Some(view) = image.views.get(&key) {
                return Ok(view.clone());
            }
            self.retained_surface(device, &mut image)?
        };
        let Some(surface) = surface else {
            // Never acquire Device while retaining an image-state lock: issue
            // holds Device before visiting the same image incarnation.
            return device.cold_image("image_view", |native| {
                self.realize_view(native, usage, info)
            });
        };
        let view = device.texture_view(&surface, info.clone()).map_err(fault)?;
        let mut image = self.owner.image.lock().map_err(fault)?;
        Ok(image.views.entry(key).or_insert(view).clone())
    }
}
