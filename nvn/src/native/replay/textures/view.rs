//! Cache the exact view specification passed to Vulkan with its native identity.
use super::*;

pub(super) struct Subresources {
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
}

pub(super) fn subresources(
    view: Option<TextureView>,
    description: layout::TexDesc,
    layers: u32,
    storage: bool,
    attachment: bool,
) -> Result<Subresources, Error> {
    use crate::native::texture_view::subresource_range;
    let mips = view.filter(|view| view.set_levels);
    let mips = subresource_range(
        mips.map_or(0, |view| u32::from(view.base_level)),
        mips.map_or(u32::from(storage), |view| u32::from(view.levels)),
        description.level_count(),
    )?;
    let layers = if attachment && description.target == 2 {
        description
            .depth
            .checked_shr(mips.start)
            .unwrap_or(0)
            .max(1)
    } else {
        layers
    };
    let array = view.filter(|view| view.set_layers);
    let array = subresource_range(
        array.map_or(0, |view| u32::from(view.min_layer)),
        array.map_or(0, |view| u32::from(view.layers)),
        layers,
    )?;
    Ok(Subresources {
        base_level: mips.start,
        levels: mips.end - mips.start,
        base_layer: array.start,
        layers: array.end - array.start,
    })
}

pub(in crate::native::replay) struct View {
    pub id: u64,
    pub specification: g::TextureView,
}

impl Executor {
    pub(in crate::native::replay) fn texture_view_specification(
        &self,
        attached: AttachedTexture,
        view: u64,
    ) -> Result<&g::TextureView, Error> {
        let owner = self.operation_textures.owner(attached.serial.value());
        self.textures
            .get(&owner)
            .and_then(|texture| texture.views.values().find(|cached| cached.id == view))
            .map(|cached| &cached.specification)
            .ok_or(Error::Argument)
    }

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
