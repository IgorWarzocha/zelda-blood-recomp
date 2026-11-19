//! Bind an existing exact device image as the owner, not as a CPU replica.
use super::*;

impl Executor {
    pub(in crate::native::replay::textures) fn admit_resident_view_source(
        &self,
        runtime: &Runtime,
        serial: u64,
        definition: &crate::native::texture::Texture,
    ) -> Result<bool, Error> {
        if !runtime.replay_recording
            || self.audit.enabled()
            || runtime.frame_dump.is_some()
            || self.image_consumers.pinned(serial)
        {
            return Ok(false);
        }
        let Some(native) = self.textures.get(&serial) else {
            return Ok(false);
        };
        let Some(owner) = &native.resident else {
            return Ok(false);
        };
        if owner.backing.cpu_address.is_some()
            || owner.cpu_stamp.is_some()
            || owner.dirty.is_empty()
            || !owner.overwritten.is_empty()
            || native.progress.pending()
            || native.source.is_some()
            || native.gpu_source.is_some()
        {
            return Ok(false);
        }
        let spans = runtime.gpu_spans(definition.storage, definition.layout.size)?;
        let [current] = spans.as_slice() else {
            return Ok(false);
        };
        let backing = owner.backing;
        if (
            current.serial,
            current.offset,
            current.size,
            current.storage_size,
            current.cpu_address,
        ) != (
            backing.serial,
            backing.offset,
            backing.size,
            backing.storage_size,
            backing.cpu_address,
        ) || self
            .texture_residents
            .any_overlap(&spans, |other| other != serial)
        {
            // The ordinary residency path can merge another layout, retire a
            // superseded owner, or suspend for canonical publication.
            return Ok(false);
        }
        runtime.counter_span_dependency(&spans)?;
        self.pools.ensure_healthy(runtime)?;
        // This is the actual dirty allocation, with no competing backing
        // owner and no CPU refresh. Keep exact view resolution, ordered
        // hazard registration and recording lifetime in their ordinary path.
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static VIEWS: AtomicU64 = AtomicU64::new(0);
        let views = VIEWS.fetch_add(1, Relaxed) + 1;
        if views.is_power_of_two() {
            eprintln!(
                "nvn: direct resident image-source materializations={views}; current dirty device owner, no CPU replica or ownership transfer"
            );
        }
        Ok(true)
    }
}
