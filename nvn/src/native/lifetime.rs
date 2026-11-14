//! Finalization drops object ownership, not registered descriptors or recorded
//! references. Zero-owner candidates are reclaimed without a global root walk.
use super::{Error, Runtime};

impl Runtime {
    pub(super) fn retire_pool_descriptors(
        &mut self,
        old: super::virtual_pool::PoolInfo,
    ) -> Result<(), Error> {
        self.retire_texture_source_versions(old.serial)?;
        self.retire_mapped_cpu_releases(old.serial)?;
        let retired: Vec<_> = self
            .descriptors
            .keys()
            .filter(|key| {
                if key.storage != 0 {
                    return key.storage == old.serial;
                }
                let Some(base) = old.cpu_base else {
                    return false;
                };
                if key.offset >= base.saturating_add(old.size)
                    || key.offset.saturating_add(32) <= base
                {
                    return false;
                }
                // Another imported wrapper can still expose these same 32 bytes.
                // Preserve registration when the canonical identity remains live.
                let pool = crate::record::DescriptorPoolRef {
                    addr: crate::GuestAddr::new(key.offset),
                    count: 1,
                };
                !self.descriptor_key(pool, 0).is_ok_and(|live| live == *key)
            })
            .collect();
        for key in retired {
            self.descriptors.remove(&key);
        }
        if let Some(mut renderer) = self.renderer.take() {
            let result = renderer.retire_pools(self);
            self.renderer = Some(renderer);
            result?;
        }
        self.retire_texture_candidates()
    }

    pub(super) fn retire_texture_candidates(&mut self) -> Result<(), Error> {
        // The owned token may resolve live descriptors later in this prefix.
        // Keep the catalog rooted until commit restores its bound/dirty state.
        if self.replay_in_flight() {
            return Ok(());
        }
        for serial in self.texture_owners.take_candidates() {
            if let Some(renderer) = &mut self.renderer {
                renderer.retire_texture(serial)?;
            }
            self.textures.remove(&serial);
        }
        Ok(())
    }
}
