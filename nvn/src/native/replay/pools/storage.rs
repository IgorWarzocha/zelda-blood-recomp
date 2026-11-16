//! Stable private backing ownership, range admission and physical retirement.
use super::shadow::Shadow;
use super::*;
use std::sync::Arc;

pub(in crate::native::replay) struct Pool {
    pub(in crate::native::replay) id: u64,
    pub(in crate::native::replay) shadow: Arc<Shadow>,
}
impl Pool {}

impl Executor {
    pub(in crate::native::replay) fn range(
        &mut self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<(u64, u64, u64), Error> {
        if range.address == 0 {
            return Err(Error::Unsupported("unbound buffer descriptor".into()));
        }
        let span = if range.size == 0 {
            runtime.gpu_contiguous(range.address)?
        } else {
            let spans = runtime.gpu_spans(range.address, range.size)?;
            let [span] = spans.as_slice() else {
                return Err(Error::Unsupported(
                    "one buffer view crosses distinct guest backing allocations".into(),
                ));
            };
            *span
        };
        self.range_span(runtime, span)
    }

    // Structural mapping has already been checked by the caller. Every live
    // dependency and content-authority check remains here, even on receipt reuse.
    pub(in crate::native::replay) fn range_span(
        &mut self,
        runtime: &Runtime,
        span: crate::native::virtual_pool::Span,
    ) -> Result<(u64, u64, u64), Error> {
        runtime.counter_span_dependency(&[span])?;
        // Image publication changes canonical bytes, not this native buffer.
        // Admit its source before any bridge records copies or transfers ownership.
        // Buffer publications already have their native queue-ordered owner.
        runtime.canonical_image_consumer_boundary(&[span], runtime.replay_recording)?;
        self.ensure_pool_storage(runtime, span)?;
        self.admit_texture_buffer_consumer(runtime, span)?;
        // The same shadow consumes prior GPU results in queue order. Distinct
        // canonical aliases must publish their producer before capturing RAM.
        self.buffer_alias_dependency(runtime, &[span], Some(span.serial))?;
        let pool = &self.pools[&span.serial];
        if self.command_cursor.is_some() {
            let scope = self.queued_input_scope.get_or_insert_with(Default::default);
            // Writer retirement does not authorize a later prologue to replace
            // this command's already-admitted native producer bytes.
            pool.shadow
                .protect_gpu_read(span.offset, span.size, scope)?;
            if let Some(cut) = runtime.queued_native_input_cut()? {
                pool.shadow
                    .protect_packet_sources(runtime, &cut, span.offset, span.size, scope)?;
            }
            let resident = pool.shadow.resident_ranges(runtime, &[span])?;
            if !resident.is_empty() {
                let scope = self.queued_input_scope.get_or_insert_with(Default::default);
                pool.shadow
                    .protect_resident(span.offset, &resident, scope)?;
            }
        }
        // The shader's guarded span can cover every byte of this range, not
        // only its queued CPU fragments. Unknown dynamic tails stay fully backed.
        self.gpu
            .ensure_buffer_resident(pool.id, span.offset, span.size)
            .map_err(Error::Renderer)?;
        Ok((pool.id, span.offset, span.size))
    }

    pub(in crate::native::replay) fn ensure_pool_storage(
        &mut self,
        runtime: &Runtime,
        span: crate::native::virtual_pool::Span,
    ) -> Result<(), Error> {
        if !self.pools.contains_key(&span.serial) {
            let id = self.id()?;
            // Native guest stores bypass admission hooks. Importing these
            // mutable CPU pages lets later arena reuse change an earlier GPU
            // producer/consumer after recording, even when readonly queued
            // snapshots were invalidated in favour of that GPU owner. Keep
            // the actual native owner independent; only checked canonical
            // publication may merge its bytes back into guest memory.
            let source = Shadow::new(
                runtime,
                span,
                self.pools.faulted.clone(),
                self.pools.source_changes.clone(),
            )?;
            if self.gpu.sparse_buffer_supported() {
                self.gpu
                    .create_sparse_buffer(id, span.storage_size)
                    .map_err(Error::Renderer)?;
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("nvn: demand-committed native GPU pool backing; stable logical addresses, every admitted view fully backed before execution; private owners and physical/canonical completion gates retained"));
            } else {
                self.gpu
                    .create_buffer(id, span.storage_size)
                    .map_err(Error::Renderer)?;
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("nvn: native sparse pool backing unavailable on this device/queue; retaining dense private GPU owners and queued CPU generations"));
            }
            self.gpu
                .set_buffer_publication(id, source.clone())
                .map_err(Error::Renderer)?;
            self.pools.insert(span.serial, Pool { id, shadow: source });
        }
        Ok(())
    }

    pub(in crate::native) fn retire_pools(&mut self, runtime: &Runtime) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "pool-retirement",
            "catalog-generation",
        );
        let catalog = runtime.pool_catalog()?;
        let generation = catalog.mapping_generation();
        if self.pools.retirement_current(generation) {
            return Ok(());
        }
        timing.advance("indexed-resident-owner-check");
        let retired: Vec<_> = self
            .pools
            .keys()
            .copied()
            .filter(|serial| !catalog.storage_serial_live(*serial))
            .collect();
        drop(catalog);
        timing.advance("retired-native-resources");
        for serial in retired {
            let pool = self.pools.get(&serial).ok_or(Error::Object(serial))?;
            if pool.shadow.has_writers()? {
                return Err(Error::Unsupported(
                    "shadow pool retired before canonical completion".into(),
                ));
            }
            let id = pool.id;
            let views: Vec<_> = self
                .native_texel_views
                .keys()
                .filter(|key| key.1 == id)
                .copied()
                .collect();
            for key in views {
                let view = self
                    .native_texel_views
                    .remove(&key)
                    .ok_or(Error::Argument)?;
                self.gpu
                    .destroy_texel_buffer_view(view)
                    .map_err(Error::Renderer)?;
            }
            self.gpu.destroy_buffer(id).map_err(Error::Renderer)?;
            self.pools.remove(&serial);
        }
        // Registry insert/remove invalidates this proof. A concurrent catalog
        // mutation has a different generation and is checked on the next loan.
        self.pools.retirement_checked(generation);
        Ok(())
    }
}
