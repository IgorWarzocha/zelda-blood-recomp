//! Retain checked source owners, with one verdict shared by their mutations.
use super::*;
use crate::native::{
    source_receipt::{Owner, Receipt},
    virtual_pool::Span,
};

pub(in crate::native::replay) struct SourceReceipt {
    valid: Owner,
    ready: bool,
    packet: Receipt,
    cpu_epoch: u64,
    cpu_guard: Option<::memory::CpuGuard>,
}

impl SourceReceipt {
    pub(in crate::native::replay) fn reusable(&self, runtime: &Runtime) -> Result<bool, Error> {
        Ok(self.ready && self.current(runtime)?)
    }
    pub(in crate::native::replay) fn current(&self, runtime: &Runtime) -> Result<bool, Error> {
        runtime.image_table_sources_healthy()?;
        Ok(runtime.replay_recording
            && runtime.frame_dump.is_none()
            && self.valid.0.current()
            && self.packet.current()
            && self.cpu_epoch == runtime.source_publication_epoch()
            && self
                .cpu_guard
                .as_ref()
                .is_none_or(|guard| guard.is_active()))
    }
}

impl Executor {
    pub(in crate::native::replay) fn retain_texture_sources(
        &mut self,
        runtime: &Runtime,
        serials: &[u64],
    ) -> Result<Option<SourceReceipt>, Error> {
        if !runtime.replay_recording || self.audit.enabled() || runtime.frame_dump.is_some() {
            return Ok(None);
        }
        self.pools.ensure_healthy(runtime)?;
        let cpu_epoch = runtime.source_publication_epoch();
        let mut receipt = SourceReceipt {
            valid: Owner::default(),
            ready: false,
            packet: Receipt::default(),
            cpu_epoch,
            cpu_guard: None,
        };
        let valid = receipt.valid.0.clone();
        let Some(packet) = runtime.image_table_source_receipt(&[], &valid)? else {
            return Ok(None);
        };
        receipt.packet = packet;
        // Subscribe before inspecting any source. Remaps invalidate even when
        // a later allocation reuses the same serial, address or native ID.
        runtime.pool_catalog()?.subscribe_mappings(&valid)?;
        // Cache an unsupported owner until that precise cause changes. This
        // first pass performs no source subscriptions or CPU/version checks.
        for &serial in serials {
            let owner = self.operation_textures.owner(serial);
            let native = self.textures.get(&serial);
            let backing = native.and_then(|native| native.source_backing());
            let unsupported = owner != serial
                || self.image_consumers.pinned(serial)
                || native.is_none_or(|native| {
                    native.resident.is_some() || native.progress.pending() || backing.is_none()
                })
                || backing.is_some_and(|span| self.texture_residents.has_overlap(&[span]));
            if unsupported {
                self.textures.subscribe(serial, &valid);
                if owner != serial {
                    self.textures.subscribe(owner, &valid);
                }
                if let Some(backing) = backing {
                    self.texture_residents.subscribe(backing, &valid);
                }
                return Ok(Some(receipt));
            }
        }
        let mut sources = Vec::with_capacity(serials.len());
        let mut backings = Vec::with_capacity(serials.len());
        let mut stamps = Vec::new();
        for &serial in serials {
            if self.operation_textures.owner(serial) != serial
                || self.image_consumers.pinned(serial)
            {
                return Ok(None);
            }
            let Some(native) = self.textures.get(&serial) else {
                return Ok(None);
            };
            // Dirty owners retain their ordinary mapped conflict path. This
            // receipt describes immutable uploads and read-only conversions.
            if native.resident.is_some() || native.progress.pending() {
                return Ok(None);
            }
            let (backing, version, gpu) = if let Some(source) = &native.source {
                if let Some(stamp) = &source.stamp {
                    stamps.push(stamp.clone());
                }
                (source.backing(), source.retained_version(), false)
            } else if let Some(source) = &native.gpu_source {
                let (backing, version, buffer, copies, stamp) = source.retained_source();
                if self
                    .pools
                    .get(&backing.serial)
                    .is_none_or(|pool| pool.id != buffer)
                {
                    return Ok(None);
                }
                for &(id, offset, size, version) in copies {
                    let Some(pool) = self.pools.by_id(id) else {
                        return Ok(None);
                    };
                    if !pool
                        .shadow
                        .subscribe_input_copy(offset, size, version, &valid)?
                    {
                        return Ok(None);
                    }
                }
                if let Some(stamp) = stamp {
                    stamps.push(stamp);
                }
                (backing, version, true)
            } else {
                return Ok(None);
            };
            // A pre-existing alternate image owner needs its original route.
            // New overlapping owners invalidate this exact physical/CPU range.
            if self.texture_residents.has_overlap(&[backing]) {
                return Ok(None);
            }
            if backing.cpu_address.is_some()
                && (native.source.as_ref().is_some_and(|s| s.stamp.is_none())
                    || native
                        .gpu_source
                        .as_ref()
                        .is_some_and(|s| s.retained_source().4.is_none()))
            {
                return Ok(None);
            }
            self.textures.subscribe(serial, &valid);
            self.texture_residents.subscribe(backing, &valid);
            self.pools.subscribe_source(backing, &valid);
            sources.push((backing, version, gpu));
            backings.push(backing);
        }
        let Some(packet) = runtime.image_table_source_receipt(&sources, &valid)? else {
            return Ok(None);
        };
        if !runtime.subscribe_image_writer_domains(&backings, &valid)? {
            return Ok(None);
        }
        // Original source proofs, exact mappings and all writer domains still
        // close cold admission. This loop does not run on a table hit.
        for (&serial, &backing) in serials.iter().zip(&backings) {
            let definition = self
                .texture_definition(runtime, serial)
                .ok_or(Error::Object(serial))?;
            let spans = runtime.gpu_spans(definition.storage, definition.layout.size)?;
            if !matches!(spans.as_slice(), [current] if same_backing(*current, backing))
                || !self.reuse_sampled_source(
                    runtime,
                    serial,
                    definition.storage,
                    definition.layout.size,
                )?
            {
                return Ok(None);
            }
        }
        self.sync_source_observation(runtime);
        let cpu_guard = if stamps.is_empty() {
            None
        } else {
            let mut memory = runtime.memory.lock().map_err(|_| Error::Argument)?;
            let Some(guard) = memory.cpu_guard().filter(|guard| guard.is_active()) else {
                return Ok(None);
            };
            if !memory
                .subscribe_cpu_write_stamps(&stamps, &valid.0, &mut self.source_observation)
                .map_err(|_| Error::Argument)?
            {
                return Ok(None);
            }
            Some(guard)
        };
        if !packet.current() || !receipt.packet.current() {
            return Ok(None);
        }
        receipt.cpu_guard = cpu_guard;
        receipt.ready = true;
        self.pools.ensure_healthy(runtime)?;
        Ok(receipt.current(runtime)?.then_some(receipt))
    }
}

fn same_backing(a: Span, b: Span) -> bool {
    (a.serial, a.offset, a.size, a.storage_size, a.cpu_address)
        == (b.serial, b.offset, b.size, b.storage_size, b.cpu_address)
}
