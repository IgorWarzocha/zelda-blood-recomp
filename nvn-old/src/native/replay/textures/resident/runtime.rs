//! Renderer-loan entry points for texture visibility.
use super::*;
use crate::native::DeviceSession;

impl Runtime {
    pub(in crate::native) fn materialize_gpu_textures(
        &mut self,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "texture materialization requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer.materialize_texture_address(self, address, size);
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }
}
impl DeviceSession {
    pub(in crate::native) fn materialize_range_visibility(
        &mut self,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "range visibility requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer
                .publish_buffer_prefix(self)
                .and_then(|_| renderer.materialize_texture_address(self, address, size));
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }

    /// CPU reservations may cross pools or cover bytes outside any GPU mapping.
    pub(in crate::native) fn materialize_cpu_textures(
        &mut self,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "texture materialization requires renderer admission".into(),
            ));
        }
        if size == 0 {
            return Ok(());
        }
        address.checked_add(size).ok_or(Error::Argument)?;
        if let Some(mut renderer) = self.renderer.take() {
            let owners: Vec<_> = renderer
                .memory
                .backings
                .iter()
                .copied()
                .filter(|serial| {
                    renderer.memory.images[serial]
                        .resident
                        .as_ref()
                        .is_some_and(|r| {
                            !r.dirty.is_empty()
                                && r.backing.cpu_address.is_some_and(|base| {
                                    overlaps(address, size, base, r.backing.size)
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

    /// Materialize only already executed writers; this never drains future jobs.
    /// Call before backing retirement/remapping and before shutdown drops GPU state.
    pub fn materialize_textures(&mut self) -> Result<(), Error> {
        if self.replay_in_flight() {
            return Err(Error::Unsupported(
                "texture materialization requires renderer admission".into(),
            ));
        }
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer.materialize_textures(self);
            self.renderer = Some(renderer);
            result?;
        }
        Ok(())
    }
}
