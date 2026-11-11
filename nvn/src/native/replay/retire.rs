//! Candidate retirement follows semantic owners; Vulkan retains physical use.
use super::{Error, Executor};
impl Executor {
    pub(in crate::native) fn retire_texture(&mut self, serial: u64) -> Result<(), Error> {
        let Some(texture) = self.textures.get(&serial) else {
            return Ok(());
        };
        let id = texture.id;
        let gpu_bytes = texture.allocation_bytes;
        let canonical_bytes = texture.canonical_bytes;
        for &view in texture.views.values() {
            self.gpu
                .destroy_texture_view(view)
                .map_err(Error::Renderer)?;
        }
        self.gpu.destroy_texture(id).map_err(Error::Renderer)?;
        self.textures.remove(&serial);
        self.texture_cache.gpu_bytes -= gpu_bytes;
        self.texture_cache.canonical_bytes -= canonical_bytes;
        self.texture_residents.remove(&serial);
        Ok(())
    }
}
