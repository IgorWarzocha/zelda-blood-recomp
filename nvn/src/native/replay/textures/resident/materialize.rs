//! Dirty ownership, release snapshots and actual canonical consumers.
use super::*;

impl Executor {
    pub(in crate::native) fn has_dirty_textures(&self) -> bool {
        self.dirty_textures().next().is_some()
    }

    pub(in crate::native) fn materialize_texture_address(
        &mut self,
        runtime: &Runtime,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        runtime.counter_address_dependency(address, size)?;
        self.materialize_buffer_address(runtime, address, size)?;
        if size == 0 {
            return Ok(());
        }
        for span in runtime.gpu_spans(address, size)? {
            self.materialize_texture_span(runtime, span.serial, span.offset, span.size)?;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn counter_destination_boundary(
        &mut self,
        runtime: &Runtime,
        address: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, 16)?;
        let aliases: Vec<_> = self
            .texture_residents
            .overlapping(&spans)
            .into_iter()
            .filter(|serial| {
                self.textures[serial].resident.as_ref().is_some_and(|r| {
                    !r.dirty.is_empty() && spans.iter().any(|span| span_overlaps(&r.backing, span))
                })
            })
            .collect();
        for serial in aliases {
            let resident = self.textures[&serial].resident.as_ref().unwrap();
            if resident.backing.cpu_address.is_some() {
                if resident.unsnapshotted {
                    self.cpu_materialization_required = true;
                    self.textures
                        .get_mut(&serial)
                        .unwrap()
                        .resident
                        .as_mut()
                        .unwrap()
                        .force_snapshot = true;
                    return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
                }
                if let Some(epoch) = runtime.previous_span_epoch(&[resident.backing])? {
                    return Err(Error::ReplayDependency(epoch));
                }
            }
            // A real image/counter alias must transition canonical ownership.
            // Device-only images require this exact materialization, not a
            // global mapped-image drain at every unrelated report/reset.
            self.materialize_texture(runtime, serial)?;
        }
        // Earlier imported buffer writes are already ordered before the query
        // fence. Their completion publishes metadata before counter bytes;
        // they need no CPU materialization here.
        Ok(())
    }

    pub(in crate::native) fn dirty_textures(&self) -> impl Iterator<Item = u64> + '_ {
        self.texture_residents.iter().filter_map(|&serial| {
            self.textures[&serial]
                .resident
                .as_ref()
                .filter(|r| {
                    !r.dirty.is_empty()
                        && (r.backing.cpu_address.is_none()
                            || r.unsnapshotted
                            || self.textures[&serial].progress.pending())
                })
                .map(|_| serial)
        })
    }

    pub(in crate::native) fn pending_readback_bytes(&self) -> u64 {
        // Resident dirtiness is not host staging. Internal recording budgets
        // must not force every GPU result through RAM merely because it is big.
        self.publications
            .iter()
            .map(|w| w.retained_bytes())
            .chain(self.storage_faults.iter().map(|w| w.retained_bytes()))
            .chain(
                self.recorded_storage_faults
                    .iter()
                    .map(|w| w.retained_bytes()),
            )
            .fold(
                self.recorded_publications
                    .retained_bytes()
                    // Retained scratch is charged to bridge admission, but it
                    // is not a pending readback that a prefix can release.
                    .saturating_add(self.bridge_scratch.pending_bytes()),
                u64::saturating_add,
            )
    }

    pub(in crate::native) fn materialize_texture_span(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        let requested = runtime.pool_catalog()?.storage_span(serial, offset, size)?;
        let owners: Vec<_> = self
            .texture_residents
            .overlapping(&[requested])
            .into_iter()
            .filter_map(|id| {
                self.textures[&id]
                    .resident
                    .as_ref()
                    .filter(|r| !r.dirty.is_empty() && span_overlaps(&r.backing, &requested))
                    .map(|_| id)
            })
            .collect();
        for owner in owners {
            self.materialize_texture(runtime, owner)?;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn materialize_texture_words(
        &mut self,
        runtime: &Runtime,
        operands: &[Span],
    ) -> Result<(), Error> {
        for owner in self.texture_residents.overlapping(operands) {
            let native = &self.textures[&owner];
            let resident = native.resident.as_ref().ok_or(Error::Argument)?;
            if resident.dirty.is_empty() {
                continue;
            }
            let backing = resident.backing;
            let dirty = resident.dirty.clone();
            let coverage = self.texture_write_coverage(runtime, owner, &dirty)?;
            for operand in operands.iter().filter(|span| span_overlaps(span, &backing)) {
                // Project only the selected operands, not their intervening
                // timestamp, sibling texels, or alignment padding.
                let bytes = usize::try_from(operand.size).map_err(|_| Error::Argument)?;
                let projected = super::overwrite::project(&[0..bytes], *operand, backing)?;
                if projected.iter().any(|word| {
                    let at = coverage.partition_point(|texels| texels.end <= word.start);
                    coverage
                        .get(at)
                        .is_some_and(|texels| texels.start < word.end)
                }) {
                    self.materialize_texture(runtime, owner)?;
                    break;
                }
            }
        }
        Ok(())
    }

    pub(in crate::native) fn materialize_textures(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if !self.healthy() {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let owners: Vec<_> = self.dirty_textures().collect();
        for owner in owners {
            self.materialize_texture(runtime, owner)?;
        }
        Ok(())
    }

    pub(in crate::native) fn materialize_texture(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("image-materialize", "owner-state");
        if !self.healthy() {
            return Err(Error::Renderer(vk::Error::Device));
        }
        self.begin_source_observation(runtime);
        self.poll_image_consumers(runtime)?;
        if let Some(epoch) = self.image_consumers.dependency(serial) {
            return Err(Error::ReplayDependency(epoch));
        }
        timing.resource(
            serial,
            self.textures[&serial]
                .resident
                .as_ref()
                .map_or(0, |r| r.backing.size),
        );
        let writes = self.textures[&serial]
            .resident
            .as_ref()
            .map(|r| r.pending_writes.clone())
            .unwrap_or_default();
        // Retain ownership on failure. Never claim visibility after a failed
        // download or retire an image whose only current bytes are on the GPU.
        if let Some(resident) = self.textures[&serial]
            .resident
            .as_ref()
            .filter(|r| !r.dirty.is_empty())
        {
            if self.replay_can_retry(runtime)
                && (resident.unsnapshotted || self.textures[&serial].progress.pending())
            {
                return self.suspend_image_consumer(runtime, &[serial]);
            }
            if runtime.replay_recording
                && resident.backing.cpu_address.is_some()
                && resident.unsnapshotted
            {
                self.cpu_materialization_required = true;
                self.textures
                    .get_mut(&serial)
                    .unwrap()
                    .resident
                    .as_mut()
                    .unwrap()
                    .force_snapshot = true;
                return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
            }
            if resident.backing.cpu_address.is_some() && !resident.unsnapshotted {
                if !runtime.canonical_completion {
                    if self.replay_can_retry(runtime) {
                        if let Some(epoch) = runtime.previous_span_epoch(&[resident.backing])? {
                            return Err(Error::ReplayDependency(epoch));
                        }
                    } else {
                        timing.advance("prior-writer-completion");
                        runtime.wait_previous_writers(&[resident.backing])?;
                    }
                }
                if self.textures[&serial].progress.pending() {
                    return Err(Error::Argument);
                }
            } else if self.replay_can_retry(runtime) {
                return self.suspend_image_consumer(runtime, &[serial]);
            } else {
                timing.advance("record-wait-and-publish");
                let queued = self.deferred_textures.len();
                self.texture_writebacks(runtime, serial, &writes)?;
                if self.deferred_textures.len() != queued {
                    if let Some(resident) = self
                        .textures
                        .get_mut(&serial)
                        .and_then(|texture| texture.resident.as_mut())
                    {
                        resident.unsnapshotted = false;
                        resident.force_snapshot = false;
                        resident.pending_writes.clear();
                    }
                    return Ok(());
                }
            }
        }
        timing.advance("retire-ownership");
        self.retire_materialized_texture(runtime, serial)
    }

    pub(in crate::native::replay::textures) fn retire_materialized_texture(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        self.relinquish_texture_dirty_owner(runtime, serial)
    }

    pub(in crate::native::replay::textures) fn relinquish_texture_dirty_owner(
        &mut self,
        runtime: &Runtime,
        serial: u64,
    ) -> Result<(), Error> {
        if let Some(resident) = &mut self.textures.get_mut(&serial).unwrap().resident {
            resident.dirty.clear();
            resident.pending_writes.clear();
            resident._dirty_lease = Default::default();
            resident.unsnapshotted = false;
            resident.force_snapshot = false;
        }
        runtime.track_resident_texture(serial, None)?;
        Ok(())
    }

    pub(in crate::native) fn snapshot_mapped_textures(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        // Native loads/stores cannot pass guarded guest PTEs. Keep their GPU
        // owner until actual CPU admission or an explicit canonical consumer.
        // Unsupported guard backends retain the eager visibility boundary.
        let guarded = runtime.native_gpu_guard_active();
        let owners: Vec<_> = self
            .texture_residents
            .iter()
            .copied()
            .filter(|serial| {
                self.textures[serial].resident.as_ref().is_some_and(|r| {
                    r.backing.cpu_address.is_some()
                        && r.unsnapshotted
                        && !r.dirty.is_empty()
                        && (!guarded || r.force_snapshot)
                })
            })
            .collect();
        for serial in owners {
            let writes = self.textures[&serial]
                .resident
                .as_ref()
                .unwrap()
                .pending_writes
                .clone();
            let task = self.queue_texture_writeback(runtime, serial, &writes)?;
            self.recorded_publications.image(task)?;
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .unsnapshotted = false;
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .force_snapshot = false;
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .pending_writes
                .clear();
            self.textures
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                ._dirty_lease = Default::default();
        }
        Ok(())
    }
}
