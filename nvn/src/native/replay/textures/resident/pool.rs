//! Pool lifecycle visibility affects that mapping, not every live GPU image.
use super::*;

impl Runtime {
    pub(in crate::native) fn materialize_pool_visibility(
        &mut self,
        object: u64,
    ) -> Result<(), Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        // Preserve the existing buffer release, including device-only backing.
        // Do not turn it into a renderer-wide image download.
        let result = renderer.publish_canonical_prefix(self, true);
        self.renderer = Some(renderer);
        result?;
        self.materialize_pool_textures(object)
    }

    pub(in crate::native) fn materialize_pool_textures(
        &mut self,
        object: u64,
    ) -> Result<(), Error> {
        if !c_texture_fence_policy() {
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
                .texture_residents
                .iter()
                .copied()
                .filter(|serial| {
                    let resident = renderer.textures[serial].resident.as_ref().unwrap();
                    !resident.dirty.is_empty()
                        && (resident.backing.pool == object
                            || self.textures.get(serial).is_some_and(|texture| {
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
