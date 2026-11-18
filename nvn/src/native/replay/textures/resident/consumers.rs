//! A typed stage is one canonical consumer of its overlapping device images.
//! Record independent snapshots together rather than fencing each directory entry.
use super::*;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_ESTIMATED_RETAINED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_OWNERS: usize = 32;

fn batchable(texture: &Texture) -> bool {
    texture.resident.as_ref().is_some_and(|resident| {
        resident.backing.cpu_address.is_none()
            && resident.unsnapshotted
            && !resident.dirty.is_empty()
            && !texture.progress.pending()
    })
}

impl Executor {
    pub(in crate::native::replay) fn materialize_texture_candidates(
        &mut self,
        runtime: &Runtime,
        candidates: &[u64],
    ) -> Result<(), Error> {
        // Membership was deduplicated when the immutable typed plan was built.
        // Image-free and texel-buffer-only stages never inspect the resident set.
        if candidates.is_empty() {
            return Ok(());
        }
        if self
            .texture_residents
            .iter()
            .filter(|&&serial| batchable(&self.textures[&serial]))
            .take(1)
            .count()
            == 0
        {
            return Ok(());
        }
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-consumer-batch",
            "exact-alias-dependencies",
        );
        let mut seen_owners = HashSet::new();
        let mut owners = Vec::new();
        let mut retained = 0;
        for &serial in candidates {
            let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
            let (_, spans) = self.texture_source_geometry(
                runtime,
                serial,
                &texture,
                source_geometry::Consumer::CanonicalBatch,
            )?;
            let spans = spans.as_slice();
            runtime.counter_span_dependency(spans)?;
            let mut shared = None;
            for owner in self.texture_residents.overlapping(spans) {
                if owner == serial || seen_owners.contains(&owner) {
                    continue;
                }
                let native = &self.textures[&owner];
                let resident = native.resident.as_ref().ok_or(Error::Argument)?;
                // Mapped images keep their CPU loan/prefix boundary. Pending
                // generations keep their existing ordered publication consumer.
                if !batchable(native) {
                    continue;
                }
                // Catalogue-only destination protection permits exact adoption.
                // Never preempt that path with a canonical CPU roundtrip.
                if !self.operation_textures.view_prepared(serial)
                    && !self.operation_textures.contains(&owner)
                {
                    continue;
                }
                // Catalogue protection is not a prepared Vulkan view. A
                // convertible device image can still hand off through the
                // native pool; batch only actual canonical fallbacks.
                if self.can_route_device_image(runtime, owner, resident.backing)? {
                    continue;
                }
                let bytes = resident.backing.size.saturating_mul(2);
                if bytes > MAX_ESTIMATED_RETAINED_BYTES {
                    continue;
                }
                // Most catalogue candidates have no snapshot-eligible alias.
                // Their ordinary view admission still owns the source proof;
                // do not repeat it merely to discover there is no batch work.
                if shared.is_none() {
                    shared = Some(self.shared_texture_owner(runtime, serial)?);
                }
                if shared == Some(Some(owner))
                    || !self.cut_owner_needed(runtime, owner, serial, spans)?
                    || self
                        .plan_prepared_image_read(runtime, serial, owner, spans)?
                        .is_some()
                {
                    continue;
                }
                if owners.len() == MAX_OWNERS || retained + bytes > MAX_ESTIMATED_RETAINED_BYTES {
                    self.materialize_device_image_batch(runtime, &owners)?;
                    owners.clear();
                    retained = 0;
                }
                seen_owners.insert(owner);
                owners.push(owner);
                retained += bytes;
            }
        }
        timing.advance("snapshot-submit-publish");
        if !owners.is_empty() {
            self.materialize_device_image_batch(runtime, &owners)?;
        }
        Ok(())
    }

    fn materialize_device_image_batch(
        &mut self,
        runtime: &Runtime,
        owners: &[u64],
    ) -> Result<(), Error> {
        if owners.is_empty() {
            return Ok(());
        }
        if !self.healthy() {
            return Err(Error::Renderer(vk::Error::Device));
        }
        if self.replay_can_retry(runtime) {
            return self.suspend_image_consumer(runtime, owners);
        }
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-device-batch",
            "record-snapshots",
        );
        self.begin_source_observation(runtime);
        let mut retained = 0u64;
        for &serial in owners {
            let writes = self.textures[&serial]
                .resident
                .as_ref()
                .ok_or(Error::Argument)?
                .pending_writes
                .clone();
            let task = self.queue_texture_writeback(runtime, serial, &writes)?;
            retained = retained.saturating_add(task.retained_bytes());
            self.recorded_publications.image(task)?;
        }
        timing.resource(owners.len() as u64, retained);
        timing.advance("ordered-canonical-consumer");
        self.complete_recorded_prefix(runtime)?;
        // Keep every owner dirty until the entire batch has passed publication.
        // No submitted or completed token alone establishes canonical visibility.
        for &serial in owners {
            self.retire_materialized_texture(runtime, serial)?;
        }
        static BATCHES: AtomicU64 = AtomicU64::new(0);
        static IMAGES: AtomicU64 = AtomicU64::new(0);
        static BYTES: AtomicU64 = AtomicU64::new(0);
        IMAGES.fetch_add(owners.len() as u64, Ordering::Relaxed);
        BYTES.fetch_add(retained, Ordering::Relaxed);
        let count = BATCHES.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: typed-stage device-image consumers batches={count} images={} retained_bytes={} serial_fences_avoided={}; exact alias/texel consumers, physical/fault/canonical proofs retained",
                IMAGES.load(Ordering::Relaxed),
                BYTES.load(Ordering::Relaxed),
                IMAGES.load(Ordering::Relaxed).saturating_sub(count),
            );
        }
        Ok(())
    }
}
