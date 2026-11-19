//! Pool lifecycle visibility affects that mapping, not every live GPU image.
use super::*;
use crate::native::DeviceSession;

impl DeviceSession {
    pub(in crate::native) fn materialize_pool_visibility(
        &mut self,
        object: u64,
    ) -> Result<(), Error> {
        self.publish_pool_prefix()?;
        self.materialize_pool_textures(object)
    }

    pub(in crate::native) fn materialize_mapping_visibility(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        self.publish_pool_prefix()?;
        self.materialize_mapped_textures(ranges)
    }

    fn publish_pool_prefix(&mut self) -> Result<(), Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        // Preserve the existing buffer release, including device-only backing.
        // Do not turn it into a renderer-wide image download.
        let result = renderer.publish_canonical_prefix(self, true);
        self.renderer = Some(renderer);
        result
    }

    pub(in crate::native) fn materialize_mapped_textures(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "mapping visibility requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let owners: Vec<_> = renderer
                .memory
                .backings
                .iter()
                .copied()
                .filter(|serial| {
                    let resident = renderer.memory.images[serial].resident.as_ref().unwrap();
                    !resident.dirty.is_empty()
                        && self.shared.textures.get(serial).is_some_and(|texture| {
                            ranges.iter().any(|&(address, size)| {
                                overlaps(texture.storage, resident.backing.size, address, size)
                            })
                        })
                })
                .collect();
            let result = owners
                .into_iter()
                .try_for_each(|serial| renderer.materialize_texture(self, serial));
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }

    pub(in crate::native) fn materialize_pool_textures(
        &mut self,
        object: u64,
    ) -> Result<(), Error> {
        if !self.native_gpu_guard_active() {
            return self.materialize_textures();
        }
        let info = match self.pool_info(object) {
            Ok(info) => info,
            // A new pool has no previous image ownership to publish.
            Err(Error::Object(_)) => return Ok(()),
            Err(error) => return Err(error),
        };
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "pool visibility requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let owners: Vec<_> = renderer
                .memory
                .backings
                .iter()
                .copied()
                .filter(|serial| {
                    let resident = renderer.memory.images[serial].resident.as_ref().unwrap();
                    !resident.dirty.is_empty()
                        && (resident.backing.pool == object
                            || self.shared.textures.get(serial).is_some_and(|texture| {
                                overlaps(
                                    texture.storage,
                                    resident.backing.size,
                                    info.base,
                                    info.size,
                                )
                            }))
                })
                .collect();
            let result = owners
                .into_iter()
                .try_for_each(|serial| renderer.materialize_texture(self, serial));
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }
}
