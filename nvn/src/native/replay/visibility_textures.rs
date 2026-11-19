//! CPU visibility retains exact image generations across renderer reuse.
use super::{Error, Executor, image_consumer::Owner};
use crate::native::DeviceSession;

#[derive(Default)]
pub(in crate::native) struct VisibilityTextures {
    owners: Vec<Owner>,
    leases: Vec<crate::texture_lifetime::Leases>,
}

impl VisibilityTextures {
    pub(super) fn len(&self) -> usize {
        self.owners.len()
    }

    pub(in crate::native) fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }
}

impl Executor {
    pub(super) fn retain_visibility_texture(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        canonical_generation: u64,
    ) -> Result<(), Error> {
        let texture = self
            .memory
            .images
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        self.memory.images.invalidate(serial);
        self.deferred_textures.owners.push(Owner {
            serial,
            image: texture.id,
            image_generation: texture.generation(),
            canonical_generation,
            epoch: runtime.active_replay_epoch()?,
        });
        self.deferred_textures
            .leases
            .push(runtime.shared.texture_owners.lease([serial]));
        self.image_consumers.pin_visibility(serial);
        self.memory.cache.inactive.pin(serial);
        Ok(())
    }

    pub(in crate::native) fn retire_visibility_textures(
        &mut self,
        runtime: &DeviceSession,
        textures: &mut VisibilityTextures,
    ) -> Result<(), Error> {
        for &owner in &textures.owners {
            // The immutable ticket must publish, but a later native write
            // keeps its dirty ownership. Identity cannot migrate while pinned.
            self.complete_image_consumer_owner(runtime, owner)?;
        }
        for owner in textures.owners.drain(..) {
            self.image_consumers.unpin_visibility(owner.serial)?;
            if !self.image_consumers.visibility_pinned(owner.serial)
                && !self.operation_textures.residency_pinned(owner.serial)
                && !self.scene.protects(owner.serial)
            {
                self.memory.cache.inactive.unpin(owner.serial);
            }
        }
        textures.leases.clear();
        Ok(())
    }
}
