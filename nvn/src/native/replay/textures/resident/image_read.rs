//! An overlapping read-only view may need different image geometry while an
//! earlier view needs the actual producer to remain fixed for this operation.
use super::buffer_bridge::{RawSource, raw_source};
use super::*;

pub(in crate::native::replay::textures) struct ImageRead {
    owner: u64,
    image: u64,
    generation: u64,
    producer: RawSource,
    offset: u64,
    requested: Span,
    layers: std::collections::BTreeSet<(u32, u32)>,
}

/// Content identity only. Every consumer must still prove that the live
/// producer owns all selected texels and clear overlapping publications.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::native::replay::textures) struct ImageReplica {
    owner: u64,
    image: u64,
    generation: u64,
    producer_offset: u64,
    backing: u64,
    offset: u64,
    size: u64,
}

impl ImageRead {
    fn replica(&self) -> ImageReplica {
        ImageReplica {
            owner: self.owner,
            image: self.image,
            generation: self.generation,
            producer_offset: self.offset,
            backing: self.requested.serial,
            offset: self.requested.offset,
            size: self.requested.size,
        }
    }
}

impl Executor {
    /// This narrow replica consumes only bytes wholly supplied by one dirty
    /// image. No padding, canonical complement or second producer is inferred.
    /// The caller still decides the real view's read/write intent.
    pub(super) fn plan_prepared_image_read(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        owner: u64,
        spans: &[Span],
    ) -> Result<Option<ImageRead>, Error> {
        let [requested] = spans else { return Ok(None) };
        if !runtime.replay_recording
            || self.audit.enabled()
            || runtime.frame_dump.is_some()
            || requested.cpu_address.is_some()
            || !self.operation_textures.view_prepared(owner)
            || self.operation_textures.view_prepared(serial)
            || self.image_consumers.pinned(owner)
            || self
                .textures
                .get(&serial)
                .is_some_and(|t| t.resident.is_some() || t.progress.pending())
        {
            return Ok(None);
        }
        let native = &self.textures[&owner];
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
        let definition = runtime.textures.get(&owner).ok_or(Error::Object(owner))?;
        let Some(producer) = raw_source(&definition)? else {
            return Ok(None);
        };
        let current = runtime.gpu_spans(definition.storage, producer.allocation.size)?;
        if !matches!(current.as_slice(), [s]
            if (s.serial, s.offset, s.size, s.cpu_address)
                == (backing.serial, backing.offset, backing.size, None))
        {
            return Ok(None);
        }
        let target = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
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
        if let Some(pool) = self.pools.get(&requested.serial) {
            let selected = needed
                .iter()
                .map(|range| Span {
                    offset: requested.offset + range.start as u64,
                    size: range.len() as u64,
                    ..*requested
                })
                .collect::<Vec<_>>();
            if pool.shadow.pending_epoch(&selected)?.is_some() {
                return Ok(None);
            }
        }
        // Prove there is no independent current image owner for these texels.
        // Exact image authority excludes newer buffer writes to its texels;
        // the ordinary image-to-buffer/direct-write admission enforces that.
        for other in self.texture_residents.overlapping(spans) {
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
        runtime: &Runtime,
        serial: u64,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        read: ImageRead,
    ) -> Result<(), Error> {
        let definition = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let desc = definition.desc;
        let id = self.textures[&serial].id;
        let original = self
            .textures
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
        let replica = read.replica();
        let texture = self.textures.get_mut(&serial).ok_or(Error::Argument)?;
        if texture.image_replica == Some(replica) {
            // The ordinary image-use ledger orders this draw after the
            // original upload. It need not have physically completed yet.
            report_replica_reuse(read.requested.size);
            return Ok(());
        }
        texture.image_replica = None;
        self.with_gpu_tiled_image(
            read.owner,
            read.producer.description,
            read.producer.allocation,
            &read.layers,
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
        let texture = self.textures.get_mut(&serial).ok_or(Error::Argument)?;
        texture.next_image_generation()?;
        self.texture_cache.canonical_bytes -= texture.canonical_bytes;
        texture.canonical_bytes = 0;
        texture
            .shadow
            .lock()
            .map_err(|_| Error::Argument)?
            .replace(Default::default(), 0);
        texture.source = None;
        texture.image_replica = Some(replica);
        self.texture_cache.source_backings.remove(&serial);
        report_replica(self.command_cursor, read.owner, serial, read.requested.size);
        Ok(())
    }
}

fn report_replica_reuse(bytes: u64) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static REUSES: AtomicU64 = AtomicU64::new(0);
    static BACKING_BYTES: AtomicU64 = AtomicU64::new(0);
    let total = BACKING_BYTES.fetch_add(bytes, Relaxed) + bytes;
    let count = REUSES.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: ordered device image replica reuses={count} backing_bytes={total}; skipped image read, retile, detile and image upload after live ownership and publication checks"
        );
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
