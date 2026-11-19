//! An overlapping read-only view may need different image geometry while an
//! earlier view needs the actual producer to remain fixed for this operation.
use super::buffer_bridge::{RawSource, raw_source};
use super::*;
use crate::native::DeviceSession;

pub(in crate::native::replay::textures) struct ImageRead {
    owner: u64,
    image: u64,
    generation: u64,
    producer: RawSource,
    offset: u64,
    requested: Span,
    layers: std::collections::BTreeSet<(u32, u32)>,
}

impl Executor {
    /// This narrow replica consumes only bytes wholly supplied by one dirty
    /// image. No padding, canonical complement or second producer is inferred.
    /// The caller still decides the real view's read/write intent.
    pub(super) fn plan_prepared_image_read(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        owner: u64,
        spans: &[Span],
    ) -> Result<Option<ImageRead>, Error> {
        let [requested] = spans else { return Ok(None) };
        if !runtime.phase.recording()
            || self.audit.enabled()
            || runtime.frame_dump.is_some()
            || requested.cpu_address.is_some()
            || !self.operation_textures.view_prepared(owner)
            || self.operation_textures.view_prepared(serial)
            || self.image_consumers.pinned(owner)
            || self
                .memory
                .images
                .get(&serial)
                .is_some_and(|t| t.resident.is_some() || t.progress.pending())
        {
            return Ok(None);
        }
        let native = &self.memory.images[&owner];
        let image = native.id;
        let generation = native.image_generation;
        let Some(resident) = native.resident.as_ref() else {
            return Ok(None);
        };
        let backing = resident.backing;
        if !resident.unsnapshotted
            || native.progress.pending()
            || backing.serial != requested.serial
            || backing.cpu_address.is_some()
        {
            return Ok(None);
        }
        let Some(offset) = requested.offset.checked_sub(backing.offset) else {
            return Ok(None);
        };
        if offset
            .checked_add(requested.size)
            .is_none_or(|end| end > backing.size)
            || !self.texture_detile_range_supported(offset, requested.size)
        {
            return Ok(None);
        }
        let definition = runtime
            .shared
            .textures
            .get(&owner)
            .ok_or(Error::Object(owner))?;
        let Some(producer) = raw_source(&definition)? else {
            return Ok(None);
        };
        let current = definition.spans(runtime, producer.allocation.size)?;
        if !matches!(&current[..], [s]
            if (s.serial, s.offset, s.size, s.cpu_address)
                == (backing.serial, backing.offset, backing.size, None))
        {
            return Ok(None);
        }
        let target = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let desc = target.desc;
        if desc.samples > 1 {
            return Ok(None);
        }
        let geometry = target.layout;
        if geometry.size != requested.size {
            return Ok(None);
        }
        let writes = super::super::readback::write_specs(&definition, &resident.pending_writes)?;
        let available = self.coverage_for_subresources(owner, producer.description, &writes)?;
        let available = self.owned_texture_coverage(owner, available);
        let needed = self.full_texture_coverage(serial, desc, geometry)?;
        if needed.is_empty()
            || needed.iter().any(|range| {
                let start = offset as usize + range.start;
                let end = offset as usize + range.end;
                let at = available.partition_point(|r| r.end <= start);
                available
                    .get(at)
                    .is_none_or(|r| r.start > start || r.end < end)
            })
        {
            return Ok(None);
        }
        if let Some(pool) = self.memory.pools.get(&requested.serial) {
            let selected = needed
                .iter()
                .map(|range| Span {
                    offset: requested.offset + range.start as u64,
                    size: range.len() as u64,
                    ..*requested
                })
                .collect::<Vec<_>>();
            if pool.shadow.owns_any(&selected)? {
                return Ok(None);
            }
        }
        // Prove there is no independent current image owner for these texels.
        // Exact image authority excludes newer buffer writes to its texels;
        // the ordinary image-to-buffer/direct-write admission enforces that.
        for other in self.memory.backings.overlapping(spans) {
            if other != serial
                && other != owner
                && self.cut_owner_needed(runtime, other, serial, spans)?
            {
                return Ok(None);
            }
        }
        Ok(Some(ImageRead {
            owner,
            image,
            generation,
            producer,
            offset,
            requested: *requested,
            layers: writes.into_keys().collect(),
        }))
    }

    pub(in crate::native::replay::textures) fn record_prepared_image_read(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        read: ImageRead,
    ) -> Result<(), Error> {
        let definition = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let desc = definition.desc;
        let id = self.memory.images[&serial].id;
        let original = self
            .memory
            .images
            .get(&read.owner)
            .ok_or(Error::Object(read.owner))?;
        if (original.id, original.image_generation) != (read.image, read.generation)
            || original.progress.pending()
            || !original.resident.as_ref().is_some_and(|r| r.unsnapshotted)
        {
            return Err(
                Error::Argument.context("prepared GPU texture replica lost its original producer")
            );
        }
        // The producer's prepared view pins its identity throughout this
        // admission. No colour/depth feedback alias is installed: the source
        // remains independently writable after this earlier snapshot.
        runtime.canonical_image_consumer_boundary(&[read.requested], true)?;
        self.with_gpu_tiled_replica(
            TiledSource {
                owner: read.owner,
                image: read.image,
                generation: read.generation,
                levels: read.layers,
            },
            read.producer.description,
            read.producer.allocation,
            |executor, buffer| {
                executor.upload_gpu_texture_storage(
                    serial,
                    id,
                    desc,
                    geometry,
                    extent,
                    info,
                    astc,
                    upload::GpuSourceData {
                        buffer,
                        offset: read.offset,
                        size: read.requested.size,
                    },
                )
            },
        )?;
        let texture = self.memory.images.get_mut(&serial).ok_or(Error::Argument)?;
        texture.next_image_generation()?;
        self.memory.cache.canonical_bytes -= texture.canonical_bytes;
        texture.canonical_bytes = 0;
        texture
            .shadow
            .lock()
            .map_err(|_| Error::Argument)?
            .replace(Default::default(), 0);
        texture.source = None;
        self.memory.cache.source_backings.remove(&serial);
        report_replica(self.command_cursor, read.owner, serial, read.requested.size);
        Ok(())
    }
}

fn report_replica(command: Option<(u64, u64, usize)>, owner: u64, serial: u64, bytes: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static REPLICAS: AtomicU64 = AtomicU64::new(0);
    let count = REPLICAS.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: ordered device image replicas={count} command={command:?} owner={owner} target={serial} backing_bytes={bytes}; covered texels copied before guest operation, image writer and canonical release unchanged"
        );
    }
}
