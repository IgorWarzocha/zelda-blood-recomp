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
    mapped: bool,
}

impl SourceReceipt {
    pub(in crate::native::replay) fn mapped(&self) -> bool {
        self.mapped
    }

    pub(in crate::native::replay) fn reusable(&self, runtime: &Runtime) -> Result<bool, Error> {
        Ok(self.ready && self.current(runtime)?)
    }
    pub(in crate::native::replay) fn current(&self, runtime: &Runtime) -> Result<bool, Error> {
        runtime.image_table_sources_healthy()?;
        Ok(runtime.replay_recording
            && runtime.frame_dump.is_none()
            && self.valid.0.current()
            && self.packet.current()
            && self.cpu_epoch == runtime.source_publication_epoch())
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
            mapped: false,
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
            let (backing, version, gpu, stamp) = if let Some(source) = &native.source {
                (
                    source.backing(),
                    source.retained_version(),
                    false,
                    source.stamp.as_ref(),
                )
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
                (backing, version, true, stamp)
            } else {
                return Ok(None);
            };
            // A pre-existing alternate image owner needs its original route.
            // New overlapping owners invalidate this exact physical/CPU range.
            if self.texture_residents.has_overlap(&[backing]) {
                return Ok(None);
            }
            match (backing.cpu_address, stamp) {
                (Some(_), Some(stamp)) => stamps.push(stamp.clone()),
                (None, None) => {}
                _ => {
                    report_cpu_source_fallback();
                    return Ok(None);
                }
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
        if !stamps.is_empty() {
            let qualified = runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .subscribe_cpu_write_stamps(&stamps, &valid.0)
                .map_err(|error| {
                    Error::Argument.context(format!("sampled table CPU source: {error:?}"))
                })?;
            if !qualified {
                report_cpu_source_fallback();
                return Ok(None);
            }
            receipt.mapped = true;
        }
        if !packet.current() || !receipt.packet.current() {
            return Ok(None);
        }
        receipt.ready = true;
        self.pools.ensure_healthy(runtime)?;
        Ok(receipt.current(runtime)?.then_some(receipt))
    }
}

fn report_cpu_source_fallback() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static REJECTED: AtomicU64 = AtomicU64::new(0);
    let count = REJECTED.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: immutable sampled table CPU-source receipt rejections={count}; ordinary source admission"
        );
    }
}

fn same_backing(a: Span, b: Span) -> bool {
    (a.serial, a.offset, a.size, a.storage_size, a.cpu_address)
        == (b.serial, b.offset, b.size, b.storage_size, b.cpu_address)
}
