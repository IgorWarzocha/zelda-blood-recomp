//! Move device-only image authority to the existing native buffer owner.
use super::*;
use crate::native::DeviceSession;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) enum Bridge {
    Recorded,
    Unsupported(&'static str),
}

pub(super) struct RawSource {
    pub(super) description: layout::TexDesc,
    pub(super) allocation: layout::Layout,
}

pub(super) fn raw_source(
    texture: &crate::native::texture::Texture,
) -> Result<Option<RawSource>, Error> {
    let description = texture.desc;
    let allocation = texture.layout;
    let info = layout::format_info(description.format).map_err(texture_error)?;
    Ok((description.samples <= 1
        && allocation.size <= 128 * 1024 * 1024
        && super::super::readback::raw_tiled_aspect(description, info).is_some())
    .then_some(RawSource {
        description,
        allocation,
    }))
}

fn current_backing(backing: Span, current: Span) -> bool {
    (
        current.serial,
        current.offset,
        current.size,
        current.cpu_address,
    ) == (
        backing.serial,
        backing.offset,
        backing.size,
        backing.cpu_address,
    )
}

impl Executor {
    /// Candidate screening for an already-batchable device-only owner. Never
    /// records a transfer and does not bypass the real view's pending checks.
    pub(super) fn can_route_device_image(
        &self,
        runtime: &DeviceSession,
        serial: u64,
        backing: Span,
    ) -> Result<bool, Error> {
        if !runtime.phase.recording()
            || self.audit.enabled()
            || runtime.frame_dump.is_some()
            || self.image_consumers.pinned(serial)
            || self.scene.protects(serial)
            || self.operation_textures.view_prepared(serial)
        {
            return Ok(false);
        }
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let Some(source) = raw_source(&texture)? else {
            return Ok(false);
        };
        let spans = texture.spans(runtime, source.allocation.size)?;
        Ok(matches!(&spans[..], [current] if current_backing(backing, *current)))
    }

    pub(in crate::native::replay) fn admit_texture_buffer_consumer(
        &mut self,
        runtime: &DeviceSession,
        requested: Span,
    ) -> Result<(), Error> {
        let owners = self.memory.backings.overlapping(&[requested]);
        for owner in owners {
            if self.dirty_texture_intersects(runtime, owner, &[requested])?
                && matches!(
                    self.move_image_to_buffer(runtime, owner)?,
                    Bridge::Unsupported(_)
                )
            {
                self.materialize_texture(runtime, owner)?;
            }
        }
        Ok(())
    }

    pub(super) fn move_image_to_buffer(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<Bridge, Error> {
        let original_cpu_proof = if let Some(source) = self.memory.images.get(&serial) {
            let baseline = source.shadow.lock().map_err(|_| Error::Argument)?;
            baseline
                .inherited
                .as_ref()
                .and_then(|inherited| inherited.proof.as_deref().cloned())
                .or_else(|| {
                    source
                        .resident
                        .as_ref()
                        .and_then(|resident| resident.cpu_stamp.clone())
                })
        } else {
            None
        };
        if let Some(proof) = &original_cpu_proof
            && !runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(proof)
                .map_err(|_| Error::Argument)?
        {
            // Page observations do not distinguish canonical neighbour stores
            // from native ABA. Texel equality cannot renew this handoff proof.
            eager(
                524288,
                "image-to-buffer original CPU observation changed; canonical consumer retains source ownership",
            );
            return Ok(Bridge::Unsupported("original-cpu-proof-changed"));
        }
        self.refresh_mapped_owner(runtime, serial)?;
        let native = self
            .memory
            .images
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let Some(resident) = native.resident.as_ref() else {
            return Ok(Bridge::Unsupported("no-native-resident"));
        };
        // Only an actual active CPU guard permits mapped authority to move
        // without publication; native accesses must fault into real admission.
        if resident.backing.cpu_address.is_some() && !runtime.native_gpu_guard_active() {
            eager(
                65536,
                "GPU image-to-buffer path retains canonical release for native-mapped CPU backing",
            );
            return Ok(Bridge::Unsupported("mapped-without-native-guard"));
        }
        let blocked = if !runtime.phase.recording() {
            Some("synchronous-consumer")
        } else if self.audit.enabled() {
            Some("image-audit")
        } else if !resident.unsnapshotted {
            Some("no-unsnapshotted-generation")
        } else if native.progress.pending() {
            Some("pending-canonical-ticket")
        } else if self.image_consumers.pinned(serial) {
            Some("image-consumer-pin")
        } else if self.scene.protects(serial) {
            Some("scene-image-pin")
        } else if self.operation_textures.view_prepared(serial) {
            Some("prepared-operation-view")
        } else {
            None
        };
        if let Some(reason) = blocked {
            eager(
                131072,
                "GPU image-to-buffer path retains pending, audited, synchronous or same-operation prepared image consumers",
            );
            return Ok(Bridge::Unsupported(reason));
        }
        let backing = resident.backing;
        let writes = resident.pending_writes.clone();
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let Some(RawSource {
            description,
            allocation,
        }) = raw_source(&texture)?
        else {
            eager(
                262144,
                "GPU image-to-buffer path retains multisample, converted/combined-depth-stencil/ASTC or oversized canonical consumers",
            );
            return Ok(Bridge::Unsupported("unsupported-storage-conversion"));
        };
        let spans = texture.spans(runtime, allocation.size)?;
        let [current] = &spans[..] else {
            return Ok(Bridge::Unsupported("split-current-backing"));
        };
        if !current_backing(backing, *current) {
            return Ok(Bridge::Unsupported("current-backing-changed"));
        }
        runtime.counter_span_dependency(&[backing])?;
        runtime.pending_gpu_spans(&[backing])?;
        self.buffer_alias_dependency(runtime, &[backing], Some(backing.serial))?;
        // This invocation owns both the description and pending-write list.
        // Carry its checked selection through coverage and transfer routing.
        let selection = super::super::readback::write_specs(&texture, &writes)?;
        let coverage = self.coverage_for_subresources(serial, description, &selection)?;
        let coverage = self.owned_texture_coverage(serial, coverage);
        if coverage.is_empty() {
            return Ok(Bridge::Unsupported("no-surviving-dirty-texels"));
        }
        let source = &self.memory.images[&serial];
        let source_baseline = source.shadow.lock().map_err(|_| Error::Argument)?;
        let producer_gpu_baseline = source_baseline.bytes.clone();
        let producer_baseline = match &source_baseline.inherited {
            Some(inherited) => inherited.bytes.clone(),
            None => source_baseline.bytes.clone(),
        };
        drop(source_baseline);
        let producer_generation = source.image_generation;
        let subresources = selection.into_keys().collect();
        self.ensure_pool_storage(runtime, backing)?;
        let pool = self.memory.pools[&backing.serial].id;
        let observation = self.begin_image_buffer_observation(
            serial,
            backing,
            pool,
            description,
            allocation,
            &coverage,
        );
        // Validate every destination before either copy route can mutate it.
        let ranges = coverage
            .iter()
            .map(|r| {
                let size = (r.end - r.start) as u64;
                Ok((
                    pool,
                    backing
                        .offset
                        .checked_add(r.start as u64)
                        .ok_or(Error::Argument)?,
                    size,
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        for &(_, offset, size) in &ranges {
            self.gpu
                .ensure_buffer_resident(pool, offset, size)
                .map_err(Error::Renderer)?;
        }
        let copied = ranges.iter().map(|r| r.2).sum::<u64>();
        if !self.try_direct_image_to_buffer(
            serial,
            description,
            allocation,
            &subresources,
            &coverage,
            pool,
            backing.offset,
        )? {
            let pieces: Vec<_> = coverage
                .iter()
                .zip(&ranges)
                .map(|(r, &(id, offset, size))| (id, offset, r.start as u64, size))
                .collect();
            self.with_gpu_tiled_image(
                serial,
                description,
                allocation,
                &subresources,
                |executor, tiled| {
                    executor
                        .gpu
                        .copy_buffer_pack(tiled, &pieces, false)
                        .map_err(Error::Renderer)
                },
            )?;
        }
        // The body conversion precedes the consuming operation. Its native buffer
        // writer now owns canonical dirtiness, including through later prefixes.
        self.record_buffer_writes(runtime, &ranges)?;
        let shadow = self.memory.pools[&backing.serial].shadow.clone();
        shadow.inherit_image_producer(
            backing,
            producer_baseline,
            producer_gpu_baseline,
            serial,
            producer_generation,
            original_cpu_proof,
            &coverage,
        )?;
        self.relinquish_texture_dirty_owner(runtime, serial)?;
        // Authority now belongs to the native buffer writer. Keeping every
        // historical wrapper's clean image pins a second, soon-stale copy of
        // recycled render-target storage. The guest definition survives; a
        // later image consumer reconstructs from the actual buffer authority.
        // Vulkan retains this image and its views through the recorded copy.
        let image_bytes = self.memory.images[&serial].allocation_bytes;
        self.retire_texture(serial)?;
        super::super::traffic::resident_edge(self.gpu.recorded().ok_or(Error::Argument)?, copied);
        static COPIES: AtomicU64 = AtomicU64::new(0);
        static IMAGE_BYTES: AtomicU64 = AtomicU64::new(0);
        let retired_bytes = IMAGE_BYTES.fetch_add(image_bytes, Ordering::Relaxed) + image_bytes;
        let n = COPIES.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: image-to-buffer authority transfers={n} image={serial} pool={} pool_offset={} backing_bytes={} description={description:?} copied_bytes={copied} logical_released_image_bytes={image_bytes} total_logical_released_image_bytes={retired_bytes} logical_image_bytes={} physical_image_bytes={}; buffer owns exact texels, guest definition retained, native image retirement waits for actual copy completion",
                backing.serial,
                backing.offset,
                backing.size,
                self.memory.cache.gpu_bytes,
                self.gpu.allocated_texture_bytes()
            );
        }
        self.commit_image_buffer_observation(runtime, observation);
        Ok(Bridge::Recorded)
    }
}
