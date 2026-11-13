//! Move device-only image authority to the existing native buffer owner.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) enum Bridge {
    Recorded,
    Unsupported,
}

impl Executor {
    pub(in crate::native::replay) fn admit_texture_buffer_consumer(
        &mut self,
        runtime: &Runtime,
        requested: Span,
    ) -> Result<(), Error> {
        let owners = self.texture_residents.overlapping(&[requested]);
        for owner in owners {
            let dirty = self.textures[&owner]
                .resident
                .as_ref()
                .is_some_and(|r| !r.dirty.is_empty() && span_overlaps(&r.backing, &requested));
            if dirty
                && matches!(
                    self.move_image_to_buffer(runtime, owner)?,
                    Bridge::Unsupported
                )
            {
                self.materialize_texture(runtime, owner)?;
            }
        }
        Ok(())
    }

    pub(super) fn move_image_to_buffer(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<Bridge, Error> {
        self.refresh_mapped_owner(runtime, serial)?;
        let native = self.textures.get(&serial).ok_or(Error::Object(serial))?;
        let Some(resident) = native.resident.as_ref() else {
            return Ok(Bridge::Unsupported);
        };
        // Only an actual active CPU guard permits mapped authority to move
        // without publication; native accesses must fault into real admission.
        if resident.backing.cpu_address.is_some() && !runtime.native_gpu_guard_active() {
            eager(
                65536,
                "GPU image-to-buffer path retains canonical release for native-mapped CPU backing",
            );
            return Ok(Bridge::Unsupported);
        }
        if !runtime.replay_recording
            || self.audit.enabled()
            || !resident.unsnapshotted
            || native.progress.pending()
            || self.image_consumers.pinned(serial)
            || self.operation_textures.view_prepared(serial)
        {
            eager(
                131072,
                "GPU image-to-buffer path retains pending, audited, synchronous or same-operation prepared image consumers",
            );
            return Ok(Bridge::Unsupported);
        }
        let backing = resident.backing;
        let writes = resident.pending_writes.clone();
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let description = texture.desc;
        let allocation = layout::layout(&description).map_err(texture_error)?;
        let info = layout::format_info(description.format).map_err(texture_error)?;
        if description.samples > 1
            || allocation.size > 128 * 1024 * 1024
            || info.depth
            || info.stencil
            || info.expand_rgb
            || info.conversion != layout::Conversion::None
            || (0x79..=0x94).contains(&description.format)
        {
            eager(
                262144,
                "GPU image-to-buffer path retains multisample, converted/depth/ASTC or oversized canonical consumers",
            );
            return Ok(Bridge::Unsupported);
        }
        let spans = runtime.gpu_spans(texture.storage, allocation.size)?;
        let [current] = spans.as_slice() else {
            return Ok(Bridge::Unsupported);
        };
        if (
            current.serial,
            current.offset,
            current.size,
            current.cpu_address,
        ) != (
            backing.serial,
            backing.offset,
            backing.size,
            backing.cpu_address,
        ) {
            return Ok(Bridge::Unsupported);
        }
        runtime.counter_span_dependency(&[backing])?;
        runtime.pending_gpu_spans(&[backing])?;
        self.buffer_alias_dependency(runtime, &[backing], Some(backing.serial))?;
        let coverage = self.texture_write_coverage(runtime, serial, &writes)?;
        if coverage.is_empty() {
            return Ok(Bridge::Unsupported);
        }
        let subresources = super::super::readback::write_specs(description, &writes)?
            .into_keys()
            .collect();
        self.ensure_pool_storage(runtime, backing)?;
        let pool = self.pools[&backing.serial].id;
        let pieces = coverage
            .iter()
            .map(|r| {
                let size = (r.end - r.start) as u64;
                Ok((
                    pool,
                    backing
                        .offset
                        .checked_add(r.start as u64)
                        .ok_or(Error::Argument)?,
                    r.start as u64,
                    size,
                ))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        for &(_, offset, _, size) in &pieces {
            self.gpu
                .ensure_buffer_resident(pool, offset, size)
                .map_err(Error::Renderer)?;
        }
        let ranges: Vec<_> = pieces
            .iter()
            .map(|&(id, offset, _, size)| (id, offset, size))
            .collect();
        let copied = pieces.iter().map(|p| p.3).sum::<u64>();
        self.with_gpu_tiled_image(
            serial,
            description,
            allocation.size,
            &subresources,
            |executor, tiled, bytes| {
                executor
                    .gpu
                    .copy_buffer_pack(tiled, &pieces, false)
                    .map_err(Error::Renderer)?;
                let recorded = executor.gpu.recorded().ok_or(Error::Argument)?;
                let lease = executor.bridge_scratch.retain(recorded, bytes);
                executor.gpu.retain_until_complete(lease);
                Ok(())
            },
        )?;
        // The body scatter precedes the consuming operation. Its native buffer
        // writer now owns canonical dirtiness, including through later prefixes.
        self.record_buffer_writes(runtime, &ranges)?;
        let shadow = self.pools[&backing.serial].shadow.clone();
        for &(_, offset, size) in &ranges {
            shadow.seed_gpu_input(offset, size)?;
        }
        self.relinquish_texture_dirty_owner(runtime, serial)?;
        // Authority now belongs to the native buffer writer. Keeping every
        // historical wrapper's clean image pins a second, soon-stale copy of
        // recycled render-target storage. The guest definition survives; a
        // later image consumer reconstructs from the actual buffer authority.
        // Vulkan retains this image and its views through the recorded copy.
        let image_bytes = self.textures[&serial].allocation_bytes;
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
                self.texture_cache.gpu_bytes,
                self.gpu.allocated_texture_bytes()
            );
        }
        Ok(Bridge::Recorded)
    }
}
