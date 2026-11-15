//! Prefix observations of existing CPU-visible replay inputs/writebacks.
use super::hex;
use crate::native::Runtime;
use crate::native::replay::Executor;

impl Executor {
    pub(in crate::native::replay) fn audit_images(
        &mut self,
        runtime: &Runtime,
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
            for (&serial, gpu) in &self.textures {
                if let Some((key, _)) = gpu.views.iter().find(|(_, view)| view.id == view_id) {
                    if let Some(texture) = runtime.textures.get(&serial) {
                        let text_end = key.len().saturating_sub(8);
                        self.audit.line(format!("image-view view={view_id} serial={serial} gpu={} guest_storage={:#x} desc={:?} view_format_kind_level_count_layer_count_swizzle_storage={:?} aspect_usage_hex={}", gpu.id, texture.storage, texture.desc, String::from_utf8_lossy(&key[..text_end]), hex(&key[text_end..])));
                    }
                }
            }
        }
    }

    // These are CPU-visible bytes AFTER the existing physical download/writeback.
}
