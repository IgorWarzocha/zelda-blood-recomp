//! Prefix observations of existing CPU-visible replay inputs/writebacks.
use crate::native::DeviceSession;
use crate::native::replay::Executor;

impl Executor {
    pub(in crate::native::replay) fn audit_images(
        &mut self,
        runtime: &DeviceSession,
        images: &[vk::graphics::ImageBinding],
    ) {
        if !self.audit.enabled() {
            return;
        }
        for image in images {
            let Some(view_id) = image.view else {
                continue;
            };
            if !self.audit.enabled() || !self.audit.first(format!("image-view:{view_id}")) {
                continue;
            }
            for (&serial, gpu) in &self.memory.images {
                if let Some(view) = gpu.views.values().find(|view| view.id == view_id) {
                    if let Some(texture) = runtime.shared.textures.get(&serial) {
                        let native_view =
                            crate::native::provenance::ImageView::from(&view.specification);
                        self.audit.line(format!("image-view view={view_id} serial={serial} gpu={} guest_storage={:#x} desc={:?} native_view={native_view:?}", gpu.id, texture.storage, texture.desc));
                    }
                }
            }
        }
    }

    // These are CPU-visible bytes AFTER the existing physical download/writeback.
}
