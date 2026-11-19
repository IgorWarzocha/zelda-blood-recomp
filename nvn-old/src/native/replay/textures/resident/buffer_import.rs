//! Layout-changing aliases consume the actual pool GPU version.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay::textures) fn buffer_texture_producer(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        geometry: layout::Layout,
    ) -> Result<Option<(Span, std::sync::Arc<[std::ops::Range<usize>]>)>, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-buffer-producer",
            "eligibility",
        );
        timing.resource(serial, geometry.size);
        if !runtime.phase.recording()
            || self.audit.enabled()
            || self
                .memory
                .images
                .get(&serial)
                .is_some_and(|t| t.progress.pending())
        {
            return Ok(None);
        }
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        if texture.desc.samples > 1 {
            return Ok(None);
        }
        timing.advance("mapping");
        let spans = texture.spans(runtime, geometry.size)?;
        let [backing] = &spans[..] else {
            return Ok(None);
        };
        if backing.cpu_address.is_some() && !runtime.native_gpu_guard_active() {
            return Ok(None);
        }
        timing.advance("buffer-owner");
        let Some(pool) = self.memory.pools.get(&backing.serial) else {
            return Ok(None);
        };
        let shadow = pool.shadow.clone();
        let desc = texture.desc;
        timing.advance("texel-coverage");
        let coverage = self.full_texture_coverage(serial, desc, geometry)?;
        timing.advance("unpublished-writers");
        if !shadow.transferable(backing.offset, backing.size, &coverage)? {
            return Ok(None);
        }
        Ok(Some((*backing, coverage.ranges())))
    }

    pub(in crate::native::replay::textures) fn import_buffer_texture(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        geometry: layout::Layout,
        extent: v::Extent3D,
        info: layout::FormatInfo,
        astc: bool,
        write: bool,
    ) -> Result<bool, Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-buffer-import",
            "producer-selection",
        );
        timing.resource(serial, geometry.size);
        let Some((backing, coverage)) = self.buffer_texture_producer(runtime, serial, geometry)?
        else {
            return Ok(false);
        };
        timing.advance("owner-selection");
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let desc = texture.desc;
        let spans = [backing];
        let pool = self
            .memory
            .pools
            .get(&backing.serial)
            .ok_or(Error::Argument)?;
        let shadow = pool.shadow.clone();
        let pool_id = pool.id;
        timing.advance("dependencies");
        runtime.counter_span_dependency(&spans)?;
        if write {
            runtime.pending_gpu_spans(&spans)?;
        }
        self.buffer_alias_dependency(runtime, &spans, Some(backing.serial))?;
        // Original CPU stores must already be accounted for before replacing
        // the owner's conflict witness. Continuously guarded pages cannot
        // acquire new native stores while the copy is recorded.
        timing.advance("cpu-proof");
        let stamp = if let Some(address) = backing.cpu_address {
            runtime
                .shared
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
            timing.advance("readonly-source");
            // The mapped path validated the original CPU ownership stamp.
            // Protect sealed native inputs before the actual body detile;
            // the device-only reader selects and pins them atomically itself.
            let scope = self.queued_input_scope.get_or_insert_with(Default::default);
            shadow.protect_gpu_read(backing.offset, backing.size, scope)?;
            self.admit_buffer_texture_replica(
                runtime, serial, backing, geometry, extent, info, astc, stamp,
            )?;
            return Ok(true);
        }
        // Read-only routing borrows the immutable relative plan. Allocate
        // absolute writer cuts only for a real authority transfer below.
        timing.advance("writer-coverage");
        let base = usize::try_from(backing.offset).map_err(|_| Error::Argument)?;
        let projected: Vec<_> = coverage
            .iter()
            .map(|r| base + r.start..base + r.end)
            .collect();
        let storage = texture.storage;
        timing.advance("conflict-capture");
        let canonical =
            self.capture_texture_baseline(runtime, storage, geometry.size, Default::default())?;
        timing.advance("conflict-inheritance");
        let (baseline, gpu_baseline) = shadow.transfer_baseline(backing.offset, canonical.bytes)?;
        timing.advance("cpu-proof-recheck");
        if let Some(stamp) = &stamp
            && !runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
        {
            return Ok(false);
        }
        timing.advance("write-metadata");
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
        let id = self.memory.images[&serial].id;
        timing.advance("gpu-conversion");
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
        timing.advance("ownership-transfer");
        let native = self.memory.images.get_mut(&serial).ok_or(Error::Argument)?;
        let generation = native.next_image_generation()?;
        self.memory.cache.canonical_bytes -= native.canonical_bytes;
        native.canonical_bytes = baseline.retained_pair(&gpu_baseline);
        self.memory.cache.canonical_bytes += native.canonical_bytes;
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
            _dirty_lease: runtime.shared.texture_owners.lease([serial]),
            unsnapshotted: true,
            force_snapshot: false,
            prefix_snapshot: false,
            cpu_stamp: stamp,
            cpu_source_stamp: None,
            overwritten: Vec::new(),
        });
        self.track_exact_texture_resident(serial, backing);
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
