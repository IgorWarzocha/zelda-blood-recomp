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
        optional: bool,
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
            if optional
                && self.usage == TextureUsage::Sampled
                && self.binding.capture_sampled_history(device, &mut image)?
            {
                // The row used admission time but did not copy pixels.
                return Ok(Some(0));
            }
            self.binding.capture_cpu(device, &mut image)?
        };
        if !captured {
            // A GPU-owned input retains the original eager import transaction.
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

    pub(in crate::graphics) fn detached_admitted(&self) -> Result<bool, BootFault> {
        let owner = &self.binding.owner;
        if !owner.pool.is_live() {
            return Err(fault("NVN sampled image backing has retired"));
        }
        if self.usage != TextureUsage::Sampled || self.realized.get().is_some() {
            return Ok(false);
        }
        let image = owner.image.lock().map_err(fault)?;
        if image.surface.is_some() || image.initial.is_some() {
            return Ok(false);
        }
        if image.captured.is_some() || owner.pool.source.is_none() {
            return Ok(true);
        }
        Err(fault("NVN sampled image has no ordered input admission"))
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
            if let Some(seed) = &image.captured {
                let (surface, has_storage) = seed.realize(self, device)?;
                image.captured = None;
                image.surface = Some(surface.clone());
                image.surface_has_storage = has_storage;
                return Ok(surface);
            }
            if let Some(bytes) = &image.initial {
                let want_storage = self.is_storage();
                let (native, info) = self.native_texture_with_storage(want_storage)?;
                let has_storage = native.usage.contains(vk::ImageUsageFlags::STORAGE);
                let surface = self.prepare_initial_surface(device, native, bytes, info)?;
                self.install_surface(&surface, false, None)?;
                image.initial = None;
                image.surface = Some(surface.clone());
                image.surface_has_storage = has_storage;
                return Ok(surface);
            }
        }
        // Never take Device while retaining an image or seed lock. A guarded
        // import or a GPU-only virgin image still requests ordered materialization.
        device.cold_image("image_surface", |native| self.surface(native))
    }

    fn storage_surface_prepared(&self, device: &Preparation) -> Result<nvn::Surface, BootFault> {
        if !self.owner.pool.is_live() {
            return Err(fault("NVN texture backing has retired"));
        }
        self.mark_storage();
        let needs_materialize = {
            let mut image = self.owner.image.lock().map_err(fault)?;
            if image.surface_has_storage
                && let Some(surface) = &image.surface
            {
                return Ok(surface.clone());
            }
            if let Some(surface) = &image.storage_surface {
                return Ok(surface.clone());
            }
            if let Some(surface) = &image.surface
                && !self.records_storage(true)?
            {
                return Ok(surface.clone());
            }
            if image.surface.is_none() {
                true
            } else {
                if let Some(surface) = self.lend_device_surface_for(device, true)? {
                    image.storage_surface = Some(surface.clone());
                    return Ok(surface);
                }
                false
            }
        };
        if needs_materialize {
            let surface = self.surface_prepared(device)?;
            let image = self.owner.image.lock().map_err(fault)?;
            if image.surface_has_storage || !self.records_storage(true)? {
                return Ok(surface);
            }
        }
        device.cold_image("image_storage_surface", |native| {
            self.storage_surface(native)
        })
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
        let want_storage = self.is_storage();
        let has_storage = self.records_storage(want_storage)?;
        let surface = self.lend_device_surface_for(device, want_storage)?;
        if surface.is_some() {
            image.surface_has_storage = has_storage;
        }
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
        if let Some(view) = self.owner.image.lock().map_err(fault)?.views.get(&key) {
            return Ok(view.clone());
        }
        let surface = if usage == TextureUsage::Storage {
            self.storage_surface_prepared(device)?
        } else {
            self.surface_prepared(device)?
        };
        let view = device.texture_view(&surface, info.clone()).map_err(fault)?;
        let mut image = self.owner.image.lock().map_err(fault)?;
        Ok(image.views.entry(key).or_insert(view).clone())
    }
}
