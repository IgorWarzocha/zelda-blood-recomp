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
        candidates: impl IntoIterator<Item = u64>,
    ) -> Result<(), Error> {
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
        let mut seen_candidates = HashSet::new();
        let mut seen_owners = HashSet::new();
        let mut owners = Vec::new();
        let mut retained = 0;
        for serial in candidates {
            if !seen_candidates.insert(serial) {
                continue;
            }
            let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
            let size = layout::layout(&texture.desc).map_err(texture_error)?.size;
            let spans = runtime.gpu_spans(texture.storage, size)?;
            runtime.counter_span_dependency(&spans)?;
            let shared = self.shared_texture_owner(runtime, serial)?;
            for owner in self.texture_residents.overlapping(&spans) {
                if owner == serial || shared == Some(owner) || seen_owners.contains(&owner) {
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
                let bytes = resident.backing.size.saturating_mul(2);
                if bytes > MAX_ESTIMATED_RETAINED_BYTES
                    || !self.cut_owner_needed(runtime, owner, serial, &spans)?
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
        if self.can_suspend_image_consumer(runtime) {
            return self.suspend_image_consumer(runtime, owners);
        }
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-device-batch",
            "record-snapshots",
        );
        self.begin_source_observation(runtime);
        let mut tasks = Vec::with_capacity(owners.len());
        for &serial in owners {
            let writes = self.textures[&serial]
                .resident
                .as_ref()
                .ok_or(Error::Argument)?
                .pending_writes
                .clone();
            tasks.push(self.queue_texture_writeback(runtime, serial, &writes)?);
        }
        let retained = tasks.iter().map(|task| task.retained_bytes()).sum::<u64>();
        timing.resource(owners.len() as u64, retained);
        timing.advance("submit-snapshots");
        self.finish_replay_recording()?;
        let batch = self.gpu.submitted_batch().ok_or(Error::Argument)?;
        let tasks = tasks
            .into_iter()
            .map(|task| task.bind(batch))
            .collect::<Result<Vec<_>, _>>()?;
        timing.advance("physical-and-fault-proof");
        let completed = self
            .gpu
            .wait_submitted(tasks.last().ok_or(Error::Argument)?.submitted())
            .map_err(Error::Renderer)?;
        self.validate_storage_faults(runtime, &completed)?;
        timing.advance("canonical-publication");
        for task in &tasks {
            task.apply_audited(runtime, &completed, Some(&mut self.audit))?;
        }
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
                "nvn: EXPERIMENT typed-stage device-image consumers batches={count} images={} retained_bytes={} serial_fences_avoided={}; exact alias/texel consumers, physical/fault/canonical proofs retained",
                IMAGES.load(Ordering::Relaxed),
                BYTES.load(Ordering::Relaxed),
                IMAGES.load(Ordering::Relaxed).saturating_sub(count),
            );
        }
        Ok(())
    }
}
