//! Layout-changing aliases consume the actual pool GPU version.
use super::*;

impl Executor {
    pub(in crate::native::replay::textures) fn buffer_texture_producer(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        geometry: layout::Layout,
    ) -> Result<Option<(Span, Vec<std::ops::Range<usize>>)>, Error> {
        if !runtime.replay_recording
            || self.audit.enabled()
            || self
                .textures
                .get(&serial)
                .is_some_and(|t| t.progress.pending())
        {
            return Ok(None);
        }
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        if texture.desc.samples > 1 {
            return Ok(None);
        }
        let spans = runtime.gpu_spans(texture.storage, geometry.size)?;
        let [backing] = spans.as_slice() else {
            return Ok(None);
        };
        if backing.cpu_address.is_some() && !runtime.native_gpu_guard_active() {
            return Ok(None);
        }
        let Some(pool) = self.pools.get(&backing.serial) else {
            return Ok(None);
        };
        let shadow = pool.shadow.clone();
        let desc = texture.desc;
        let mut coverage = Vec::new();
        for layer in 0..geometry.layers {
            for level in 0..desc.level_count() {
                let shape = layout::level_geometry(&desc, level, layer).map_err(texture_error)?;
                coverage.extend_from_slice(&self.texture_coverage(
                    serial,
                    desc,
                    layer,
                    level,
                    0..shape.slices,
                )?);
            }
        }
        coverage = overwrite::merge(coverage);
        let projected: Vec<_> = coverage
            .iter()
            .map(|r| backing.offset as usize + r.start..backing.offset as usize + r.end)
            .collect();
        if !shadow.transferable(backing.offset, backing.size, &projected)? {
            return Ok(None);
        }
        Ok(Some((*backing, projected)))
    }

    pub(in crate::native::replay::textures) fn import_buffer_texture(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        write: bool,
    ) -> Result<bool, Error> {
        let Some((backing, projected)) = self.buffer_texture_producer(runtime, serial, geometry)?
        else {
            return Ok(false);
        };
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let desc = texture.desc;
        let spans = [backing];
        let pool = self.pools.get(&backing.serial).ok_or(Error::Argument)?;
        let shadow = pool.shadow.clone();
        let pool_id = pool.id;
        runtime.counter_span_dependency(&spans)?;
        if write {
            runtime.pending_gpu_spans(&spans)?;
        }
        self.buffer_alias_dependency(runtime, &spans, Some(backing.serial))?;
        // Original CPU stores must already be accounted for before replacing
        // the owner's conflict witness. Continuously guarded pages cannot
        // acquire new native stores while the copy is recorded.
        let stamp = if let Some(address) = backing.cpu_address {
            runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_stamp(::memory::GuestAddr::new(address), backing.size)
                .map_err(|_| Error::Argument)?
        } else {
            None
        };
        if backing.cpu_address.is_some() && stamp.is_none() {
            return Ok(false);
        }
        if !write && runtime.frame_dump.is_none() {
            self.cache_buffer_texture_source(
                runtime, serial, backing, geometry, extent, info, astc, stamp,
            )?;
            return Ok(true);
        }
        let storage = texture.storage;
        let canonical = self.capture_texture_baseline(runtime, storage, geometry.size)?;
        let (baseline, gpu_baseline) =
            shadow.transfer_baseline(backing.offset, canonical.bytes, canonical.canonical)?;
        if let Some(stamp) = &stamp
            && !runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
        {
            return Ok(false);
        }
        let writes = (0..desc.level_count())
            .map(|level| AttachedTexture {
                serial: crate::record::TextureSerial::new(serial),
                view: Some(TextureView {
                    base_level: level as u8,
                    levels: 1,
                    min_layer: 0,
                    layers: 0,
                    format: 0,
                    target: 0,
                    swizzle: [2, 3, 4, 5],
                    depth_stencil_mode: 0,
                    set_levels: true,
                    set_layers: false,
                    set_format: false,
                    set_target: false,
                    set_swizzle: false,
                    set_depth_stencil_mode: false,
                }),
            })
            .collect::<Vec<_>>();
        let id = self.textures[&serial].id;
        self.upload_gpu_texture_storage(
            serial,
            id,
            desc,
            geometry,
            extent,
            info,
            astc,
            super::super::upload::GpuSourceData {
                buffer: pool_id,
                offset: backing.offset,
                size: backing.size,
            },
        )?;
        let native = self.textures.get_mut(&serial).ok_or(Error::Argument)?;
        let generation = native.next_image_generation()?;
        self.texture_cache.canonical_bytes -= native.canonical_bytes;
        native.canonical_bytes = baseline.len() as u64
            * if std::sync::Arc::ptr_eq(&baseline, &gpu_baseline) {
                1
            } else {
                2
            };
        self.texture_cache.canonical_bytes += native.canonical_bytes;
        native
            .shadow
            .lock()
            .map_err(|_| Error::Argument)?
            .replace_transferred(baseline, gpu_baseline, generation, stamp.clone());
        native.source = None;
        native.resident = Some(Resident {
            backing,
            dirty: writes.clone(),
            pending_writes: writes,
            _dirty_lease: runtime.texture_owners.lease([serial]),
            unsnapshotted: true,
            force_snapshot: false,
            prefix_snapshot: false,
            cpu_stamp: stamp,
            cpu_source_stamp: None,
            overwritten: Vec::new(),
        });
        self.texture_residents.insert(serial, backing);
        runtime.track_resident_texture(serial, Some(backing))?;
        shadow.relinquish_ranges(&projected)?;
        super::super::traffic::resident_edge(
            self.gpu.recorded().ok_or(Error::Argument)?,
            backing.size,
        );
        static IMPORTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let count = IMPORTS.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: resident buffer-to-image edges={count} texture={serial} bytes={}; actual GPU detile, exact texel authority transfer, canonical baseline retained",
                backing.size
            );
        }
        Ok(true)
    }
}
