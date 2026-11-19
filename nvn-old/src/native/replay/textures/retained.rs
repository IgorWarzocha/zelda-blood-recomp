//! A sampled source receipt follows one native image, not its stage's other rows.
use super::*;
use crate::native::DeviceSession;
use crate::native::{
    source_receipt::{Owner, Receipt},
    virtual_pool::Span,
};
use std::sync::Arc;

pub(in crate::native::replay) struct SourceReceipt {
    valid: Owner,
    packet: Receipt,
    mapping: Receipt,
    cpu_epoch: Option<u64>,
    mapped: bool,
}

impl SourceReceipt {
    pub(in crate::native::replay) fn mapped(&self) -> bool {
        self.mapped
    }

    pub(in crate::native::replay) fn device_native(&self) -> bool {
        self.cpu_epoch.is_none()
    }

    pub(in crate::native::replay) fn current(&self, runtime: &DeviceSession) -> bool {
        self.valid.0.current()
            && self.packet.current()
            && self.mapping.current()
            && self
                .cpu_epoch
                .is_none_or(|epoch| epoch == runtime.source_publication_epoch())
    }
}

impl Executor {
    pub(in crate::native::replay) fn retain_texture_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<Option<Arc<SourceReceipt>>, Error> {
        if !self.retained_texture_source_available(serial) {
            return Ok(None);
        }
        if let Some(link) = self.memory.images.linked_source(serial)
            && link.current(runtime)
        {
            return Ok(Some(link.clone()));
        }
        let Some(native) = self.memory.images.get(&serial) else {
            return Ok(None);
        };
        // Dirty owners retain their ordinary conflict path. This receipt
        // describes only immutable uploads and read-only conversions.
        if native.resident.is_some()
            || native.progress.pending()
            || (native.source.is_some() && native.gpu_source.is_some())
        {
            return Ok(None);
        }
        let cpu_epoch = runtime.source_publication_epoch();
        let valid = Owner::default();
        let (backing, version, gpu, stamp) = if let Some(source) = &native.source {
            (
                source.backing(),
                source.retained_version(),
                false,
                source.stamp.clone(),
            )
        } else if let Some(source) = &native.gpu_source {
            let (backing, version, buffer, copies, stamp) = source.retained_source();
            if self
                .memory
                .pools
                .get(&backing.serial)
                .is_none_or(|pool| pool.id != buffer)
            {
                return Ok(None);
            }
            for &(id, offset, size, version) in copies {
                let Some(pool) = self.memory.pools.by_id(id) else {
                    return Ok(None);
                };
                if !pool
                    .shadow
                    .subscribe_input_copy(offset, size, version, &valid.0)?
                {
                    return Ok(None);
                }
            }
            (backing, version, true, stamp.cloned())
        } else {
            return Ok(None);
        };
        if self.memory.backings.has_overlap(&[backing]) {
            return Ok(None);
        }
        let mapped = backing.cpu_address.is_some();
        if mapped != stamp.is_some() {
            report_cpu_source_fallback();
            return Ok(None);
        }

        self.memory.images.subscribe(serial, &valid.0);
        self.memory.backings.subscribe(backing, &valid.0);
        self.memory.pools.subscribe_source(backing, &valid.0);
        let mapping = runtime.pool_catalog()?.mapping_receipt();
        let packet_scoped = !gpu || mapped;
        let Some(packet) =
            runtime.subscribe_image_source(backing, version, gpu, packet_scoped, &valid.0)?
        else {
            return Ok(None);
        };
        if !runtime.subscribe_image_writer_domains(&[backing], &valid.0)? {
            return Ok(None);
        }

        // Close against exact live backing and the ORIGINAL source proof. In
        // particular, CPU watch registration does not refresh the old stamp.
        let definition = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let spans = definition.spans(runtime, definition.layout.size)?;
        if !matches!(&spans[..], [current] if same_backing(*current, backing))
            || !self.reuse_sampled_source_spans(
                runtime,
                serial,
                &mut super::source::AliasSource::new(&spans),
            )?
        {
            return Ok(None);
        }
        if let Some(stamp) = stamp {
            let qualified = runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .subscribe_cpu_write_stamps(&[stamp], &valid.0.0)
                .map_err(|error| {
                    Error::Argument.context(format!("sampled image CPU source: {error:?}"))
                })?;
            if !qualified {
                report_cpu_source_fallback();
                return Ok(None);
            }
        }
        let receipt = SourceReceipt {
            valid,
            mapping,
            packet,
            cpu_epoch: packet_scoped.then_some(cpu_epoch),
            mapped,
        };
        self.memory.pools.ensure_healthy(runtime)?;
        if !receipt.current(runtime) {
            return Ok(None);
        }
        let link = Arc::new(receipt);
        self.memory.images.link_source(serial, link.clone());
        Ok(Some(link))
    }

    pub(super) fn retained_texture_source_still_current(
        &self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> bool {
        self.retained_texture_source_available(serial)
            && self
                .operation_textures
                .retained_sampled_sources
                .get(&serial)
                .is_some_and(|receipt| receipt.current(runtime))
    }

    pub(in crate::native::replay) fn retained_texture_source_available(&self, serial: u64) -> bool {
        self.operation_textures.owner(serial) == serial && !self.image_consumers.pinned(serial)
    }
}

fn report_cpu_source_fallback() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static REJECTED: AtomicU64 = AtomicU64::new(0);
    let count = REJECTED.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: immutable sampled image CPU-source receipt rejections={count}; ordinary source admission"
        );
    }
}

fn same_backing(a: Span, b: Span) -> bool {
    (a.serial, a.offset, a.size, a.storage_size, a.cpu_address)
        == (b.serial, b.offset, b.size, b.storage_size, b.cpu_address)
}
