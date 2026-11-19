//! Bind an existing exact device image as the owner, not as a CPU replica.
use super::*;
use crate::native::DeviceSession;

#[derive(Clone, Copy, Eq, PartialEq)]
struct ViewOwner {
    image: u64,
    generation: u64,
    backing: Span,
}

impl ViewOwner {
    fn matches_backing(&self, current: &Span) -> bool {
        let backing = self.backing;
        (
            current.serial,
            current.offset,
            current.size,
            current.storage_size,
            current.cpu_address,
        ) == (
            backing.serial,
            backing.offset,
            backing.size,
            backing.storage_size,
            backing.cpu_address,
        )
    }
}

impl Executor {
    fn resident_view_owner(&self, serial: u64) -> Option<ViewOwner> {
        let native = self.memory.images.get(&serial)?;
        let owner = native.resident.as_ref()?;
        if owner.backing.cpu_address.is_some() != owner.cpu_stamp.is_some()
            || owner.dirty.is_empty()
            || !owner.overwritten.is_empty()
            || native.progress.pending()
            || native.source.is_some()
            || native.gpu_source.is_some()
        {
            return None;
        }
        Some(ViewOwner {
            image: native.id,
            generation: native.image_generation,
            backing: owner.backing,
        })
    }

    pub(in crate::native::replay::textures) fn admit_resident_view_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        definition: &crate::native::texture::Texture,
    ) -> Result<bool, Error> {
        if !runtime.phase.recording()
            || self.audit.enabled()
            || runtime.frame_dump.is_some()
            || self.image_consumers.pinned(serial)
        {
            return Ok(false);
        }
        let Some(owner) = self.resident_view_owner(serial) else {
            return Ok(false);
        };
        let (mapping, spans) = {
            let catalog = runtime.pool_catalog()?;
            let spans = catalog
                .spans(definition.storage, definition.layout.size)
                .map_err(|error| {
                    error.context(format!(
                        "resolve GPU range {:#x}+{:#x}",
                        definition.storage, definition.layout.size
                    ))
                })?;
            (catalog.mapping_generation(), spans)
        };
        let [current] = spans.as_slice() else {
            return Ok(false);
        };
        if !owner.matches_backing(current)
            || self
                .memory
                .backings
                .any_overlap(&spans, |other| other != serial)
        {
            // The ordinary residency path can merge another layout, retire a
            // superseded owner, or suspend for canonical publication.
            return Ok(false);
        }
        runtime.counter_span_dependency(&spans)?;
        self.memory.pools.ensure_healthy(runtime)?;
        let mapped = owner.backing.cpu_address.is_some();
        if mapped {
            // Validate the producer's original CPU witness before consuming
            // its image. This preserves conflicts and independent CPU bytes;
            // it can publish or discard residency when the source changed.
            self.refresh_mapped_owner(runtime, serial)?;
            if self.resident_view_owner(serial) != Some(owner)
                || self.image_consumers.pinned(serial)
                || runtime.pool_catalog()?.mapping_generation() != mapping
                || self
                    .memory
                    .backings
                    .any_overlap(&spans, |other| other != serial)
            {
                report(&MAPPED_REFRESH_FALLBACKS);
                return Ok(false);
            }
            self.memory.pools.ensure_healthy(runtime)?;
        }
        // This is the actual dirty allocation, with no competing backing
        // owner and a checked CPU witness where mapped. Keep view resolution,
        // hazard registration and recording lifetime in their ordinary path.
        report(if mapped { &MAPPED_VIEWS } else { &DEVICE_VIEWS });
        Ok(true)
    }
}

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
static DEVICE_VIEWS: AtomicU64 = AtomicU64::new(0);
static MAPPED_VIEWS: AtomicU64 = AtomicU64::new(0);
static MAPPED_REFRESH_FALLBACKS: AtomicU64 = AtomicU64::new(0);

fn report(counter: &AtomicU64) {
    let count = counter.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: direct resident image-source device_views={} mapped_views={} mapped_refresh_fallbacks={}; current dirty image owner, original CPU source witness retained, no replica or ownership transfer",
            DEVICE_VIEWS.load(Relaxed),
            MAPPED_VIEWS.load(Relaxed),
            MAPPED_REFRESH_FALLBACKS.load(Relaxed),
        );
    }
}
