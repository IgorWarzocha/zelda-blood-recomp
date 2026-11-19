//! Candidate retirement follows semantic owners; Vulkan retains physical use.
use super::{Error, Executor};
impl Executor {
    pub(in crate::native) fn retire_texture(&mut self, serial: u64) -> Result<(), Error> {
        self.texture_cache.source_backings.remove(&serial);
        let texels: Vec<_> = self
            .native_texel_views
            .keys()
            .filter(|key| key.0 == serial)
            .copied()
            .collect();
        for key in texels {
            let id = self
                .native_texel_views
                .remove(&key)
                .ok_or(Error::Argument)?;
            self.gpu
                .destroy_texel_buffer_view(id)
                .map_err(Error::Renderer)?;
        }
        let Some(texture) = self.textures.get(&serial) else {
            self.texture_cache.inactive.remove(serial);
            return Ok(());
        };
        let id = texture.id;
        let gpu_bytes = texture.allocation_bytes;
        let canonical_bytes = texture.canonical_bytes;
        for view in texture.views.values() {
            self.gpu
                .destroy_texture_view(view.id)
                .map_err(Error::Renderer)?;
        }
        self.gpu.destroy_texture(id).map_err(Error::Renderer)?;
        if platform::frame_trace::event_enabled("texture_retire") {
            platform::frame_trace::event(
                "texture_retire",
                format_args!(
                    "serial={serial} image={id} generation={} bytes={gpu_bytes}",
                    texture.generation()
                ),
            );
        }
        self.texture_cache.inactive.remove(serial);
        self.textures.remove(&serial);
        self.texture_cache.gpu_bytes -= gpu_bytes;
        self.texture_cache.canonical_bytes -= canonical_bytes;
        self.texture_residents.remove(&serial);
        Ok(())
    }
}
