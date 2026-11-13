//! Cache the exact view specification passed to Vulkan with its native identity.
use super::*;

pub(in crate::native::replay) struct View {
    pub id: u64,
    pub specification: g::TextureView,
}

impl Executor {
    pub(in crate::native::replay::textures) fn cached_texture_view(
        &mut self,
        serial: u64,
        key: Vec<u8>,
        specification: g::TextureView,
    ) -> Result<u64, Error> {
        if let Some(view) = self.textures[&serial].views.get(&key) {
            return Ok(view.id);
        }
        let id = self.id()?;
        self.gpu
            .create_texture_view(id, self.textures[&serial].id, &specification)
            .map_err(Error::Renderer)?;
        self.textures
            .get_mut(&serial)
            .ok_or(Error::Object(serial))?
            .views
            .insert(key, View { id, specification });
        Ok(id)
    }
}
