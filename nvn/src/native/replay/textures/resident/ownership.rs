//! Backing admission, alias transitions and native CPU source observation.
use super::*;
use crate::native::DeviceSession;

fn absent_mapping(error: &Error) -> bool {
    match error {
        Error::Context { source, .. } => absent_mapping(source),
        // A cache entry can outlive a removed pool, an unmapped virtual page,
        // or a replacement allocation shorter than the historical texture.
        Error::Memory { .. } | Error::Argument => true,
        _ => false,
    }
}

fn observe_cut_route(fallback: Option<&'static str>) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static GPU: AtomicU64 = AtomicU64::new(0);
    static CANONICAL: AtomicU64 = AtomicU64::new(0);
    let (route, count) = if fallback.is_some() {
        (
            "canonical-consumer-required",
            CANONICAL.fetch_add(1, Relaxed) + 1,
        )
    } else {
        ("gpu-bridge-recorded", GPU.fetch_add(1, Relaxed) + 1)
    };
    if count.is_power_of_two() {
        eprintln!(
            "nvn: requested cut-owner route={route} route_attempts={count} gpu_recorded={} canonical_attempts={} fallback={fallback:?}; exact surviving texels merge through actual buffer authority, recording is not completion",
            GPU.load(Relaxed),
            CANONICAL.load(Relaxed),
        );
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn prepare_texture_residency(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
        allow_read_replica: bool,
    ) -> Result<Option<ImageRead>, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("image-alias-admission", "mapping");
        timing.resource(serial, size);
        let texture = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        // Exact aliases retain one image owner. Other layouts merge through
        // the actual native pool writer or an explicit canonical fallback.
        let spans = texture.spans(runtime, size)?;
        timing.advance("counter-dependency");
        runtime.counter_span_dependency(&spans)?;
        timing.advance("owner-selection");
        let owners = self
            .texture_residents
            .overlapping(&spans)
            .filter(|&owner| owner != serial);
        timing.advance("alias-overlap");
        for owner in owners {
            if self.materialize_deferred_image_sources(runtime)? {
                // Batching may protect or publish this owner. Remap and select
                // again before any alias adoption, native handoff or readback.
                return self.prepare_texture_residency(runtime, serial, size, allow_read_replica);
            }
            let r = self.textures[&owner].resident.as_ref().unwrap();
            if spans.iter().any(|s| span_overlaps(s, &r.backing)) {
                timing.advance("alias-adoption");
                if self.adopt_texture_alias(runtime, serial, owner, &spans)? {
                    continue;
                }
                timing.advance("cut-owner-selection");
                if !self.cut_owner_needed(runtime, owner, serial, &spans)? {
                    continue;
                }
                if allow_read_replica
                    && let Some(read) =
                        self.plan_prepared_image_read(runtime, serial, owner, &spans)?
                {
                    return Ok(Some(read));
                }
                timing.advance("image-to-buffer");
                if matches!(
                    self.move_image_to_buffer(runtime, owner)?,
                    super::buffer_bridge::Bridge::Recorded
                ) {
                    continue;
                }
                timing.advance("canonical-fallback");
                self.materialize_texture(runtime, owner)?;
                self.textures.get_mut(&owner).unwrap().resident = None;
                self.texture_residents.remove(&owner);
            }
        }
        timing.advance("cut-owner-handoff");
        if self
            .textures
            .get(&serial)
            .and_then(|t| t.resident.as_ref())
            .is_some_and(|r| !r.overwritten.is_empty())
        {
            if self.materialize_deferred_image_sources(runtime)? {
                return self.prepare_texture_residency(runtime, serial, size, allow_read_replica);
            }
            // A cut image is stale only in superseded texels. Scatter its
            // surviving owned bytes into the same native pool as newer aliases,
            // then let ordinary view admission import that merged GPU version.
            // The bridge retires the stale image, not its guest definition.
            match self.move_image_to_buffer(runtime, serial)? {
                super::buffer_bridge::Bridge::Recorded => observe_cut_route(None),
                super::buffer_bridge::Bridge::Unsupported(reason) => {
                    observe_cut_route(Some(reason));
                    self.materialize_texture(runtime, serial)?;
                    let texture = self.textures.get_mut(&serial).unwrap();
                    texture.resident = None;
                    texture.source = None;
                    self.texture_residents.remove(&serial);
                    runtime.track_resident_texture(serial, None)?;
                }
            }
        }
        timing.advance("backing-validation");
        if let Some(r) = self.textures.get(&serial).and_then(|t| t.resident.as_ref()) {
            if spans.len() != 1
                || spans[0].serial != r.backing.serial
                || spans[0].offset != r.backing.offset
                || spans[0].size != r.backing.size
            {
                // Mapping changes must materialize before retiring old backing.
                // The lifecycle hook owns this invariant, not a guessed upload.
                if !r.dirty.is_empty() {
                    return Err(Error::Unsupported(
                        "dirty texture backing changed before visibility".into(),
                    ));
                }
                self.textures.get_mut(&serial).unwrap().resident = None;
                self.texture_residents.remove(&serial);
            }
        }
        Ok(None)
    }

    pub(in crate::native::replay::textures) fn refresh_mapped_owner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "texture-cpu-refresh",
            "source-observation",
        );
        self.sync_source_observation(runtime);
        let Some(resident) = self.textures.get(&serial).and_then(|t| t.resident.as_ref()) else {
            return Ok(());
        };
        let Some(stamp) = resident.cpu_stamp.clone() else {
            return Ok(());
        };
        let address = resident.backing.cpu_address.ok_or(Error::Argument)?;
        let size = resident.backing.size;
        timing.resource(serial, size);
        timing.advance("cpu-write-watch");
        let mut memory = runtime.shared.memory.lock().map_err(|_| Error::Argument)?;
        if let Some(source) = &resident.cpu_source_stamp
            && memory
                .cpu_source_unchanged_observed(source, &mut self.source_observation)
                .map_err(|_| Error::Argument)?
        {
            return Ok(());
        }
        self.textures
            .get_mut(&serial)
            .unwrap()
            .resident
            .as_mut()
            .unwrap()
            .cpu_source_stamp = None;
        if memory
            .cpu_write_unchanged_observed(&stamp, &mut self.source_observation)
            .map_err(|_| Error::Argument)?
        {
            // Seed exact canonical-byte validity only from the original checked
            // handoff. A fresh page observation closes native stores racing
            // capture; never restamp a failed source from current RAM.
            let source = memory
                .cpu_source_stamp_observed(
                    ::memory::GuestAddr::new(address),
                    size,
                    &mut self.source_observation,
                )
                .map_err(|_| Error::Argument)?;
            let unchanged = memory
                .cpu_write_unchanged(&stamp)
                .map_err(|_| Error::Argument)?;
            if unchanged {
                drop(memory);
                self.textures
                    .get_mut(&serial)
                    .unwrap()
                    .resident
                    .as_mut()
                    .unwrap()
                    .cpu_source_stamp = source;
                return Ok(());
            }
        }
        // Page observations include neighbour/equal stores. Only declared GPU
        // texel bytes are conflicting; other CPU bytes need a source refresh.
        let next_stamp = memory
            .cpu_write_stamp_observed(
                ::memory::GuestAddr::new(address),
                size,
                &mut self.source_observation,
            )
            .map_err(|_| Error::Argument)?
            .ok_or(Error::Argument)?;
        drop(memory);
        timing.advance("pending-coverage");
        // Unchanged mapped owners need only their original source witness.
        // Conflict coverage and baseline owners belong to the changed path.
        let native = &self.textures[&serial];
        let resident = native.resident.as_ref().ok_or(Error::Argument)?;
        let unsnapshotted = resident.unsnapshotted;
        let pending_writes = resident.pending_writes.clone();
        let progress = native.progress.clone();
        let shadow = native.shadow.clone();
        let coverage = self.texture_write_coverage(runtime, serial, &pending_writes)?;
        let texture = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let mut baseline = shadow.lock().map_err(|_| Error::Argument)?;
        timing.advance("canonical-read");
        let current = self
            .capture_texture_source(runtime, texture.storage, size, baseline.bytes.clone())?
            .bytes;
        timing.advance("conflict-detection");
        if current.len() != baseline.bytes.len() {
            return Err(Error::Argument);
        }
        let canonical = baseline
            .inherited
            .as_ref()
            .map(|inherited| inherited.bytes.clone());
        let changed = match &canonical {
            Some(canonical) => canonical.as_slice() != current.as_slice(),
            None => !baseline.same_capture(&current),
        };
        let expected = canonical.as_ref().unwrap_or(&baseline.bytes);
        if changed && self.same_texture_texels(serial, &texture, expected, &current)? {
            // A later alias may have written bytes that are padding in this
            // image. They are independent canonical bytes, not new image
            // contents: retain the GPU owner and observe that CPU publication
            // without downloading/uploading unchanged native texels.
            drop(baseline);
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .cpu_stamp = Some(next_stamp);
            return Ok(());
        }
        let pending = progress.pending() || unsnapshotted;
        let conflict = changed
            && pending
            && (progress.conflicts(expected, &current)?
                || coverage
                    .iter()
                    .any(|r| expected[r.clone()] != current[r.clone()]));
        drop(baseline);
        timing.advance("source-transition");
        if conflict {
            return Err(Error::ConcurrentWrite {
                address,
                size: size as usize,
            }
            .context(format!(
                "texture CPU source conflicts with pending image writes serial={serial} unsnapshotted={unsnapshotted}"
            )));
        }
        if changed {
            if pending {
                // This is a real CPU-source consumer, not an ordinary GPU
                // barrier. Preserve independent CPU bytes, finish its known
                // image owner, then upload the merged source before GPU reuse.
                eager(
                    64,
                    "independent CPU texture changes require a source refresh at this consumer",
                );
                self.materialize_texture(runtime, serial)?;
            }
            let texture = self.textures.get_mut(&serial).unwrap();
            texture.resident = None;
            texture.source = None;
            self.texture_residents.remove(&serial);
            runtime.track_resident_texture(serial, None)?;
        } else {
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .cpu_stamp = Some(next_stamp);
        }
        Ok(())
    }

    /// Completed canonical owners need not retain a duplicate CPU baseline.
    /// Keep the native allocation, and preserve reuse only with a fresh source
    /// proof. Dirty/unpublished owners must keep their conflict baseline.
    pub(in crate::native::replay::textures) fn release_published_texture_owner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<bool, Error> {
        let texture = &self.textures[&serial];
        if texture.progress.pending() || texture.resident.as_ref().is_some_and(|r| r.unsnapshotted)
        {
            return Ok(false);
        }
        if let Some(resident) = texture.resident.as_ref() {
            let storage = runtime
                .shared
                .textures
                .get(&serial)
                .ok_or(Error::Object(serial))?
                .storage;
            let expected = resident.backing;
            // Guest semantic leases keep the texture definition, not its old
            // GPU address mapping. Reclamation is NOT a new use of that address.
            // In particular, never refresh/watch/read an inactive retired source
            // merely to release an already-published CPU duplicate.
            let same_backing = match runtime.pool_catalog()?.spans(storage, expected.size) {
                Ok(spans) => matches!(&spans[..], [span]
                    if (span.serial, span.offset, span.size, span.storage_size, span.cpu_address)
                        == (expected.serial, expected.offset, expected.size, expected.storage_size, expected.cpu_address)),
                Err(error) if absent_mapping(&error) => false,
                Err(error) => return Err(error),
            };
            if !same_backing {
                runtime.track_resident_texture(serial, None)?;
                let texture = self.textures.get_mut(&serial).unwrap();
                texture.resident = None;
                texture.source = None;
                self.texture_residents.remove(&serial);
                static DETACHED: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let n = DETACHED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                if n.is_power_of_two() {
                    eprintln!(
                        "nvn: published shadow detached stale mappings={n} texture_serial={serial} storage={storage:#x} prior_backing={}; native image retained, source reuse invalidated, active consumers still require live mappings",
                        expected.serial
                    );
                }
                return Ok(true);
            }
        }
        self.begin_source_observation(runtime);
        self.refresh_mapped_owner(runtime, serial)?;
        if let Some(resident) = self.textures[&serial].resident.as_ref() {
            let texture = runtime
                .shared
                .textures
                .get(&serial)
                .ok_or(Error::Object(serial))?;
            let version = runtime.texture_source_version(
                resident.backing.serial,
                resident.backing.offset,
                resident.backing.size,
            )?;
            // refresh_mapped_owner either validated the published baseline or
            // invalidated residency/source after independent CPU changes. Only
            // the former can promote this already-native image to source reuse.
            let mut proof =
                source::Proof::published(resident.backing, version, resident.cpu_stamp.clone());
            let size = resident.backing.size;
            let shadow = self.textures[&serial].shadow.clone();
            let mut baseline = shadow.lock().map_err(|_| Error::Argument)?;
            let current = self
                .capture_texture_source(runtime, texture.storage, size, baseline.bytes.clone())?
                .bytes;
            let unchanged = match proof.as_ref().and_then(|p| p.stamp.as_ref()) {
                Some(stamp) => runtime
                    .shared
                    .memory
                    .lock()
                    .map_err(|_| Error::Argument)?
                    .cpu_write_unchanged(stamp)
                    .map_err(|_| Error::Argument)?,
                None => true,
            };
            if !baseline.same_capture(&current)
                || baseline.image_generation != self.textures[&serial].image_generation
                || !unchanged
            {
                // No pending GPU write needs this baseline. Keep the image
                // allocation but require a real source upload on its next use.
                proof = None;
            }
            drop(baseline);
            runtime.track_resident_texture(serial, None)?;
            let texture = self.textures.get_mut(&serial).unwrap();
            texture.resident = None;
            texture.source = proof;
            if let Some(proof) = &texture.source {
                self.texture_cache.source_backings.insert(
                    serial,
                    proof.backing(),
                    &texture.definition,
                );
            } else {
                self.texture_cache.source_backings.remove(&serial);
            }
            self.texture_residents.remove(&serial);
        }
        Ok(true)
    }

    pub(in crate::native::replay::textures) fn stage_texture_residency(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        size: u64,
    ) -> Result<(), Error> {
        if self.textures[&serial].resident.is_some() {
            return Ok(());
        }
        let texture = self
            .texture_definition(runtime, serial)
            .ok_or(Error::Object(serial))?;
        let spans = texture.spans(runtime, size)?;
        let [span] = &spans[..] else {
            eager(1, "noncontiguous backing");
            return Ok(());
        };
        if self.audit.enabled() {
            eager(32, "ordered audit readbacks enabled");
            return Ok(());
        }
        let cpu_stamp = if span.cpu_address.is_some() {
            let stamp = self.textures[&serial]
                .source
                .as_ref()
                .and_then(|p| p.stamp.clone());
            if stamp.is_none() {
                eager(4, "native CPU source observation unavailable");
                return Ok(());
            }
            stamp
        } else {
            None
        };
        // A previously prepared overlapping texture makes ownership ambiguous
        // within a single draw/dispatch (before either writer is reported).
        for other in self.operation_textures.snapshot() {
            if other == serial
                || self.operation_textures.owner(other) == serial
                || !self.operation_textures.view_prepared(other)
            {
                continue;
            }
            let Some(other_texture) = runtime.shared.textures.get(&other) else {
                continue;
            };
            let other_layout = other_texture.layout;
            let Ok(other_spans) = other_texture.spans(runtime, other_layout.size) else {
                continue;
            };
            if other_spans.iter().any(|s| span_overlaps(s, span)) {
                if let [other_span] = &other_spans[..]
                    && !self.texture_texels_overlap(runtime, serial, *span, other, *other_span)?
                {
                    continue;
                }
                eager(16, "overlapping image ownership");
                return Ok(());
            }
        }
        self.textures.get_mut(&serial).unwrap().resident = Some(Resident {
            backing: *span,
            dirty: Vec::new(),
            pending_writes: Vec::new(),
            _dirty_lease: Default::default(),
            unsnapshotted: false,
            force_snapshot: false,
            prefix_snapshot: false,
            cpu_stamp,
            cpu_source_stamp: None,
            overwritten: Vec::new(),
        });
        self.track_exact_texture_resident(serial, *span);
        Ok(())
    }
}
