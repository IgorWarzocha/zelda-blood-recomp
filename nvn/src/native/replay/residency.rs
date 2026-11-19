//! Candidate retirement follows semantic owners; Vulkan retains physical use.
use super::{Error, Executor, FastMap, backing_index, pools, textures};

#[derive(Default)]
pub(super) struct DeviceMemory {
    pub(super) images: textures::Registry,
    pub(super) cache: textures::TextureCache,
    pub(super) backings: backing_index::BackingIndex,
    pub(super) pools: pools::Registry,
    pub(super) views: FastMap<(u64, u64, u64, u64, i32), u64>,
}
impl Executor {
    pub(in crate::native) fn retire_texture(&mut self, serial: u64) -> Result<(), Error> {
        self.memory.retire_image(&mut self.gpu, serial)
    }
}

impl DeviceMemory {
    pub(super) fn install_image(&mut self, serial: u64, used_at: u64, texture: textures::Texture) {
        let bytes = texture.allocation_bytes;
        self.cache.inactive.track(serial, used_at, bytes);
        self.cache.gpu_bytes += bytes;
        assert!(self.images.insert(serial, texture).is_none());
    }
    pub(super) fn retire_pool(
        &mut self,
        gpu: &mut vk::GameRenderer,
        serial: u64,
    ) -> Result<(), Error> {
        let pool = self.pools.get(&serial).ok_or(Error::Object(serial))?;
        if pool.shadow.has_writers()? {
            return Err(Error::Unsupported(
                "shadow pool retired before canonical completion".into(),
            ));
        }
        let id = pool.id;
        self.release_views(gpu, |key| key.1 == id)?;
        gpu.destroy_buffer(id).map_err(Error::Renderer)?;
        self.pools.remove(&serial);
        Ok(())
    }
    fn release_views(
        &mut self,
        gpu: &mut vk::GameRenderer,
        matches: impl Fn(&(u64, u64, u64, u64, i32)) -> bool,
    ) -> Result<(), Error> {
        let views: Vec<_> = self
            .views
            .keys()
            .filter(|key| matches(key))
            .copied()
            .collect();
        for key in views {
            gpu.destroy_texel_buffer_view(self.views[&key])
                .map_err(Error::Renderer)?;
            self.views.remove(&key);
        }
        Ok(())
    }
    fn retire_image(&mut self, gpu: &mut vk::GameRenderer, serial: u64) -> Result<(), Error> {
        self.cache.source_backings.remove(&serial);
        self.release_views(gpu, |key| key.0 == serial)?;
        let Some(texture) = self.images.get(&serial) else {
            self.cache.inactive.remove(serial);
            return Ok(());
        };
        let id = texture.id;
        let gpu_bytes = texture.allocation_bytes;
        let canonical_bytes = texture.canonical_bytes;
        for view in texture.views.values() {
            gpu.destroy_texture_view(view.id).map_err(Error::Renderer)?;
        }
        gpu.destroy_texture(id).map_err(Error::Renderer)?;
        if platform::frame_trace::event_enabled("texture_retire") {
            platform::frame_trace::event(
                "texture_retire",
                format_args!(
                    "serial={serial} image={id} generation={} bytes={gpu_bytes}",
                    texture.generation()
                ),
            );
        }
        self.cache.inactive.remove(serial);
        self.images.remove(&serial);
        self.cache.gpu_bytes -= gpu_bytes;
        self.cache.canonical_bytes -= canonical_bytes;
        self.backings.remove(&serial);
        Ok(())
    }
}
