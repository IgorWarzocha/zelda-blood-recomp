//! Cache the exact view specification passed to Vulkan with its native identity.
use super::*;

#[derive(Eq, PartialEq, Hash)]
pub(in crate::native::replay) struct Key {
    format: i32,
    kind: i32,
    aspect: u32,
    base_level: u32,
    levels: u32,
    base_layer: u32,
    layers: u32,
    components: [i32; 4],
    usage: u32,
}

impl From<&g::TextureView> for Key {
    fn from(view: &g::TextureView) -> Self {
        Self {
            format: view.format.as_raw(),
            kind: view.kind.as_raw(),
            aspect: view.aspect.as_raw(),
            base_level: view.base_level,
            levels: view.levels,
            base_layer: view.base_layer,
            layers: view.layers,
            components: [
                view.components.r.as_raw(),
                view.components.g.as_raw(),
                view.components.b.as_raw(),
                view.components.a.as_raw(),
            ],
            usage: view.usage.as_raw(),
        }
    }
}

impl Key {
    /// Capture-only encoding: version tag, then every key field as LE u32.
    pub(in crate::native::replay) fn diagnostic_bytes(&self) -> Vec<u8> {
        let mut bytes = b"native-view-v1\0".to_vec();
        for field in [
            self.format as u32,
            self.kind as u32,
            self.aspect,
            self.base_level,
            self.levels,
            self.base_layer,
            self.layers,
            self.components[0] as u32,
            self.components[1] as u32,
            self.components[2] as u32,
            self.components[3] as u32,
            self.usage,
        ] {
            bytes.extend_from_slice(&field.to_le_bytes());
        }
        bytes
    }
}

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
        self.memory
            .images
            .get(&owner)
            .and_then(|texture| texture.views.values().find(|cached| cached.id == view))
            .map(|cached| &cached.specification)
            .ok_or(Error::Argument)
    }

    pub(in crate::native::replay::textures) fn cached_texture_view(
        &mut self,
        serial: u64,
        specification: g::TextureView,
    ) -> Result<u64, Error> {
        let key = Key::from(&specification);
        if let Some(view) = self.memory.images[&serial].views.get(&key) {
            return Ok(view.id);
        }
        let id = self.id()?;
        self.gpu
            .create_texture_view(id, self.memory.images[&serial].id, &specification)
            .map_err(Error::Renderer)?;
        self.memory
            .images
            .get_mut(&serial)
            .ok_or(Error::Object(serial))?
            .views
            .insert(key, View { id, specification });
        Ok(id)
    }
}
