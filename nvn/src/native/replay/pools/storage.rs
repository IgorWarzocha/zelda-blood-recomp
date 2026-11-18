//! Stable private backing ownership, range admission and physical retirement.
use super::shadow::Shadow;
use super::*;
use std::sync::Arc;

pub(in crate::native::replay) struct Pool {
    pub(in crate::native::replay) id: u64,
    pub(in crate::native::replay) shadow: Arc<Shadow>,
}
impl Pool {}

/// This operation passed source dependencies. The selected physical consumer
/// still chooses either the pool's ordinary gates or an immutable CPU chunk.
pub(in crate::native::replay) struct SourceRange {
    span: crate::native::virtual_pool::Span,
    id: u64,
}

impl SourceRange {
    pub(in crate::native::replay) fn binding(&self) -> (u64, u64, u64) {
        (self.id, self.span.offset, self.span.size)
    }

    pub(in crate::native::replay) fn pool(
        self,
        executor: &mut Executor,
        runtime: &Runtime,
    ) -> Result<(u64, u64, u64), Error> {
        let span = self.span;
        let pool = executor
            .pools
            .get(&span.serial)
            .filter(|pool| pool.id == self.id)
            .ok_or(Error::Object(self.id))?;
        if executor.command_cursor.is_some() {
            let scope = executor
                .queued_input_scope
                .get_or_insert_with(Default::default);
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
                let scope = executor
                    .queued_input_scope
                    .get_or_insert_with(Default::default);
                pool.shadow
                    .protect_resident(span.offset, &resident, scope)?;
            }
        }
        // The shader's guarded span can cover every byte of this range, not
        // only its queued CPU fragments. Unknown dynamic tails stay fully backed.
        executor
            .gpu
            .ensure_buffer_resident(pool.id, span.offset, span.size)
            .map_err(Error::Renderer)?;
        Ok(self.binding())
    }

    /// The caller selected its complete original CPU input under the fresh
    /// readonly proof. Its actual chunk uses retain physical completion.
    pub(in crate::native::replay) fn replaced_by_immutable(self) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static SELECTED: AtomicU64 = AtomicU64::new(0);
        static BYTES: AtomicU64 = AtomicU64::new(0);
        BYTES.fetch_add(self.span.size, Relaxed);
        let selected = SELECTED.fetch_add(1, Relaxed) + 1;
        if selected.is_power_of_two() {
            eprintln!(
                "nvn: immutable source-only admissions selected={selected} requested_bytes={}; fresh counter/image/alias/source gates retained; unused pool protection and residency omitted, actual chunk uses retain completion",
                BYTES.load(Relaxed),
            );
        }
    }
}

impl Executor {
    pub(in crate::native::replay) fn range(
        &mut self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<(u64, u64, u64), Error> {
        self.range_source(runtime, range)?.pool(self, runtime)
    }

    pub(in crate::native::replay) fn range_source(
        &mut self,
        runtime: &Runtime,
        range: Range,
    ) -> Result<SourceRange, Error> {
        if range.address == 0 {
            return Err(Error::Unsupported("unbound buffer descriptor".into()));
        }
        let span = {
            let catalog = runtime.pool_catalog()?;
            match self.declared_buffer_span(catalog.mapping_generation(), range) {
                Some(span) => span,
                None => Self::resolve_source_span(&catalog, range)?,
            }
        };
        self.range_source_span(runtime, span)
    }

    pub(in crate::native::replay) fn resolve_source_span(
        catalog: &crate::native::virtual_pool::Pools,
        Range { address, size }: Range,
    ) -> Result<crate::native::virtual_pool::Span, Error> {
        if size == 0 {
            return catalog.contiguous(address).map_err(|error| {
                error.context(format!("resolve unsized GPU buffer at {address:#x}"))
            });
        }
        let context =
            |error: Error| error.context(format!("resolve GPU range {address:#x}+{size:#x}"));
        let resolved = catalog.resolve_range(address, size).map_err(context)?;
        if let Some(span) = resolved.single_span() {
            return Ok(span);
        }
        // Adjacent extents may coalesce into one physical view. Walk the
        // complete split mapping before deciding whether it can bind.
        let spans = resolved.spans().map_err(context)?;
        match spans.as_slice() {
            [span] => Ok(*span),
            _ => Err(Error::Unsupported(
                "one buffer view crosses distinct guest backing allocations".into(),
            )),
        }
    }

    // Ordinary callers select a pool consumer immediately. Only a complete
    // readonly CPU source can choose a different physical binding afterward.
    pub(in crate::native::replay) fn range_span(
        &mut self,
        runtime: &Runtime,
        span: crate::native::virtual_pool::Span,
    ) -> Result<(u64, u64, u64), Error> {
        self.range_source_span(runtime, span)?.pool(self, runtime)
    }

    // Structural mapping was checked by the caller. Keep every logical source
    // dependency in its original order, including the shared health check.
    pub(in crate::native::replay) fn range_source_span(
        &mut self,
        runtime: &Runtime,
        span: crate::native::virtual_pool::Span,
    ) -> Result<SourceRange, Error> {
        self.buffer_source_dependencies(runtime, span, true)?;
        Ok(SourceRange {
            span,
            id: self.pools[&span.serial].id,
        })
    }

    pub(in crate::native::replay) fn buffer_source_dependencies(
        &mut self,
        runtime: &Runtime,
        span: crate::native::virtual_pool::Span,
        ensure_storage: bool,
    ) -> Result<(), Error> {
        let clear = self.clear_source_gates(runtime, span);
        // Image publication changes canonical bytes, not this native buffer.
        // Admit its source before any bridge records copies or transfers ownership.
        // Buffer publications already have their native queue-ordered owner.
        if clear.publications {
            runtime.ensure_replay_healthy()?;
        } else {
            runtime.counter_span_dependency(&[span])?;
            runtime.canonical_image_consumer_boundary(&[span], runtime.replay_recording)?;
        }
        if ensure_storage {
            self.ensure_pool_storage(runtime, span)?;
        }
        let skip_image =
            clear.images && clear.image_generation == self.texture_residents.additions();
        if !skip_image {
            self.admit_texture_buffer_consumer(runtime, span)?;
        }
        // The same shadow consumes prior GPU results in queue order. Distinct
        // canonical aliases must publish their producer before capturing RAM.
        let skip_alias = clear.aliases
            && (span.cpu_address.is_none() || clear.pool_generation == self.pools.additions());
        if skip_alias {
            self.pools.ensure_healthy(runtime)?;
        } else {
            self.buffer_alias_dependency(runtime, &[span], Some(span.serial))?;
        }
        if let Some((_, _, cursor)) = self.command_cursor {
            self.admission_windows
                .observe(cursor, [clear.publications, skip_image, skip_alias]);
        }
        Ok(())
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
