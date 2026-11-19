//! Renderer-side ownership halves of a scheduler image dependency.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::image_consumer::Owner;

impl Executor {
    pub(in crate::native::replay) fn record_image_consumer_owner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<(Owner, Option<RecordedImageWriteback>), Error> {
        let texture = self
            .memory
            .images
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let resident = texture.resident.as_ref().ok_or(Error::Argument)?;
        if resident.dirty.is_empty() {
            return Err(Error::Argument);
        }
        if !resident.unsnapshotted {
            // Reuse this generation's existing immutable ticket and ORIGINAL
            // producer epoch. Never snapshot/rebind an already pending image.
            let publication = texture.progress.latest()?.ok_or(Error::Argument)?;
            if publication.image_generation != texture.image_generation {
                return Err(
                    Error::Argument.context("pending image snapshot lost its native generation")
                );
            }
            return Ok((
                Owner {
                    serial,
                    image: texture.id,
                    image_generation: publication.image_generation,
                    canonical_generation: publication.generation,
                    epoch: publication.epoch.ok_or(Error::Argument)?,
                },
                None,
            ));
        }
        let writes = resident.pending_writes.clone();
        let mut owner = Owner {
            serial,
            image: texture.id,
            image_generation: texture.image_generation,
            canonical_generation: 0,
            epoch: runtime.active_replay_epoch()?,
        };
        let task = self.queue_texture_writeback(runtime, serial, &writes)?;
        owner.canonical_generation = task.generation();
        // Prefix release must not record a second mapped snapshot for the
        // same image generation. Dirty authority and its CPU proof remain
        // until the independent completion worker publishes this exact ticket.
        let resident = self
            .memory
            .images
            .get_mut(&serial)
            .unwrap()
            .resident
            .as_mut()
            .unwrap();
        resident.unsnapshotted = false;
        resident.force_snapshot = false;
        resident.pending_writes.clear();
        Ok((owner, Some(task)))
    }

    pub(in crate::native::replay) fn complete_image_consumer_owner(
        &mut self,
        runtime: &DeviceSession,
        owner: Owner,
    ) -> Result<(), Error> {
        let texture = self
            .memory.images
            .get(&owner.serial)
            .ok_or_else(|| {
                Error::Object(owner.serial).context(format!(
                    "image consumer native owner missing: serial={} image={} image_generation={} canonical_generation={} epoch={} logical_definition_present={}",
                    owner.serial, owner.image, owner.image_generation,
                    owner.canonical_generation, owner.epoch.0,
                    runtime.shared.textures.contains_key(&owner.serial),
                ))
            })?;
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
