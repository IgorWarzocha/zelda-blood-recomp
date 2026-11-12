//! Renderer-side ownership halves of a scheduler image dependency.
use super::*;
use crate::native::replay::image_consumer::Owner;

impl Executor {
    pub(in crate::native::replay) fn record_image_consumer_owner(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(Owner, RecordedImageWriteback), Error> {
        let texture = self.textures.get(&serial).ok_or(Error::Object(serial))?;
        let resident = texture.resident.as_ref().ok_or(Error::Argument)?;
        if resident.backing.cpu_address.is_some()
            || !resident.unsnapshotted
            || resident.dirty.is_empty()
            || texture.progress.pending()
        {
            return Err(Error::Argument);
        }
        let writes = resident.pending_writes.clone();
        let mut owner = Owner {
            serial,
            image: texture.id,
            image_generation: texture.image_generation,
            canonical_generation: 0,
        };
        let task = self.queue_texture_writeback(runtime, serial, &writes)?;
        owner.canonical_generation = task.generation();
        Ok((owner, task))
    }

    pub(in crate::native::replay) fn complete_image_consumer_owner(
        &mut self,
        runtime: &Runtime,
        owner: Owner,
    ) -> Result<(), Error> {
        let texture = self
            .textures
            .get(&owner.serial)
            .ok_or(Error::Object(owner.serial))?;
        if texture.id != owner.image || !texture.progress.published(owner.canonical_generation) {
            return Err(Error::Argument.context("image consumer lost its published generation"));
        }
        // Another queue may have recorded a newer write. Its dirty ownership
        // survives; only the captured native generation retires.
        if texture.image_generation == owner.image_generation {
            self.retire_materialized_texture(runtime, owner.serial)?;
        }
        Ok(())
    }
}
