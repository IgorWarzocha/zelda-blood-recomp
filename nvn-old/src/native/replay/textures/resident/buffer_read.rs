//! Borrow the actual ordered device version, independently of CPU publication.
use super::*;
use crate::native::DeviceSession;
use crate::native::replay::pools::OrderedTextureRead;

impl Executor {
    pub(super) fn texture_detile_range_supported(&self, offset: u64, size: u64) -> bool {
        // Bound the same descriptor ranges that detile uses. Twice the source
        // size covers expanded texels and the final uint load.
        let limit = self.gpu.texture_retile_buffer_limit();
        let alignment = u64::from(self.storage_alignment).max(4);
        size.saturating_mul(2).saturating_add(4) <= limit
            && size.saturating_add(offset % alignment) <= limit
            && offset % 4 == 0
            && size % 4 == 0
    }

    fn ordered_texture_backing(
        &self,
        runtime: &DeviceSession,
        serial: u64,
        desc: layout::TexDesc,
        geometry: layout::Layout,
        spans: &[Span],
    ) -> Option<Span> {
        let [backing] = spans else { return None };
        (runtime.phase.recording()
            && !self.audit.enabled()
            && runtime.frame_dump.is_none()
            && !self
                .memory
                .images
                .get(&serial)
                .is_some_and(|t| t.progress.pending())
            && desc.samples <= 1
            && backing.cpu_address.is_none()
            && backing.size == geometry.size
            && self.texture_detile_range_supported(backing.offset, backing.size)
            && self.memory.pools.get(&backing.serial).is_some())
        .then_some(*backing)
    }

    /// Broad preflight has no authority to choose the actual view's access.
    /// Leave these sources to their per-view GPU/texel admission instead of
    /// preemptively forcing its enclosing buffer through host publication.
    pub(in crate::native::replay::textures) fn ordered_texture_source_candidate(
        &self,
        runtime: &DeviceSession,
        serial: u64,
        desc: layout::TexDesc,
        geometry: layout::Layout,
        spans: &[Span],
    ) -> Result<bool, Error> {
        let Some(backing) = self.ordered_texture_backing(runtime, serial, desc, geometry, spans)
        else {
            return Ok(false);
        };
        let (live, frozen) = self.memory.pools[&backing.serial]
            .shadow
            .pending_cpu_read(&[backing])?;
        Ok(live || frozen.is_some())
    }

    /// None means a native replica is ready in command order. Some supplies
    /// canonical texels after the exact prerequisites, without writer authority.
    pub(in crate::native::replay::textures) fn prepare_view_texture_source(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        write: bool,
    ) -> Result<Option<source::Prepared>, Error> {
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let storage = texture.storage;
        if !write {
            let desc = texture.desc;
            let spans = texture.spans(runtime, geometry.size)?;
            if let Some(backing) =
                self.ordered_texture_backing(runtime, serial, desc, geometry, &spans)
            {
                runtime.counter_span_dependency(&spans)?;
                // A frozen buffer publication has the same ordered GPU
                // producer. An image publication does not update that pool.
                runtime.canonical_image_consumer_boundary(&spans, true)?;
                self.buffer_alias_dependency(runtime, &spans, Some(backing.serial))?;
                let texels = self.full_texture_coverage(serial, desc, geometry)?;
                let scope = self.queued_input_scope.get_or_insert_with(Default::default);
                match self.memory.pools[&backing.serial]
                    .shadow
                    .ordered_texture_read(backing.offset, backing.size, &texels, scope)?
                {
                    OrderedTextureRead::Native { frozen_writer } => {
                        let recorded = self.admit_buffer_texture_replica(
                            runtime, serial, backing, geometry, extent, info, astc, None,
                        )?;
                        if recorded {
                            self.report_ordered_source(serial, backing.size, Some(frozen_writer));
                        }
                        return Ok(None);
                    }
                    OrderedTextureRead::PaddingOnly => {
                        let boundary = {
                            let catalog = runtime.pool_catalog()?;
                            let current = catalog.spans(storage, geometry.size)?;
                            let [current] = &current[..] else {
                                return Err(Error::Argument
                                    .context("texture padding route lost contiguous backing"));
                            };
                            let mapping = catalog.mapping_version(&[(storage, geometry.size)])?;
                            let boundary = source::PaddingBoundary { backing, mapping };
                            boundary.validate(*current, mapping)?;
                            boundary
                        };
                        let selected: Vec<_> = texels
                            .iter()
                            .map(|r| Span {
                                offset: backing.offset + r.start as u64,
                                size: r.len() as u64,
                                ..backing
                            })
                            .collect();
                        self.buffer_span_read_barrier(runtime, &selected)?;
                        let source = self.prepare_padding_independent_source(
                            runtime,
                            serial,
                            geometry.size,
                            boundary,
                        )?;
                        self.report_ordered_source(serial, backing.size, None);
                        return Ok(Some(source));
                    }
                    OrderedTextureRead::NoWriter => {
                        self.buffer_span_read_barrier(runtime, &spans)?;
                        return self
                            .prepare_texture_source(runtime, serial, geometry.size)
                            .map(Some);
                    }
                }
            }
        }
        if self.import_buffer_texture(runtime, serial, geometry, extent, info, astc, write)? {
            return Ok(None);
        }
        self.materialize_buffer_address(runtime, storage, geometry.size)?;
        self.prepare_texture_source(runtime, serial, geometry.size)
            .map(Some)
    }
    fn report_ordered_source(&self, serial: u64, size: u64, frozen_writer: Option<bool>) {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        static FROZEN: AtomicU64 = AtomicU64::new(0);
        static LIVE: AtomicU64 = AtomicU64::new(0);
        static PADDING: AtomicU64 = AtomicU64::new(0);
        let (counter, route) = match frozen_writer {
            Some(true) => (&FROZEN, "ordered-frozen-publication"),
            Some(false) => (&LIVE, "ordered-live-texels"),
            None => (&PADDING, "canonical-texels-ignore-padding"),
        };
        let count = counter.fetch_add(1, Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: device texture source route={route} count={count} command={:?} texture={serial} backing_bytes={size}; retains actual buffer publisher, no CPU texel completion claimed",
                self.command_cursor,
            );
        }
    }
}
