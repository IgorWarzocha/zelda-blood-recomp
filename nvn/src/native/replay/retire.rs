//! Candidate retirement follows semantic owners; Vulkan retains physical use.
use super::{Error, Executor};
impl Executor {
    pub(in crate::native) fn retire_texture(&mut self, serial: u64) -> Result<(), Error> {
        let Some(texture) = self.textures.get(&serial) else {
            return Ok(());
        };
        let id = texture.id;
        for &view in texture.views.values() {
            self.gpu
                .destroy_texture_view(view)
                .map_err(Error::Renderer)?;
        }
        self.gpu.destroy_texture(id).map_err(Error::Renderer)?;
        self.textures.remove(&serial);
        self.texture_residents.remove(&serial);
        Ok(())
    }
}
