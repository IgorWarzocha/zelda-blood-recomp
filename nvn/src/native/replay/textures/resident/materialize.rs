//! Dirty ownership, release snapshots and actual canonical consumers.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native) fn has_dirty_textures(&self) -> bool {
        self.dirty_textures().next().is_some()
    }

    pub(in crate::native) fn materialize_texture_address(
        &mut self,
        runtime: &DeviceSession,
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
        runtime: &DeviceSession,
        address: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, 16)?;
        let aliases = self.memory.backings.overlapping(&spans);
        for serial in aliases {
            if !self.dirty_texture_intersects(runtime, serial, &spans)? {
                continue;
            }
            let resident = self.memory.images[&serial].resident.as_ref().unwrap();
            if resident.backing.cpu_address.is_some() {
                if resident.unsnapshotted {
                    self.cpu_materialization_required = true;
                    self.memory
                        .images
                        .get_mut(&serial)
                        .unwrap()
                        .resident
                        .as_mut()
                        .unwrap()
                        .force_snapshot = true;
                    return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
                }
                if let Some(epoch) = runtime.previous_span_epoch(&[resident.backing])? {
                    return Err(Error::blocked_on_replay(epoch));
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
        self.memory.backings.iter().filter_map(|&serial| {
            self.memory.images[&serial]
                .resident
                .as_ref()
                .filter(|r| {
                    !r.dirty.is_empty()
                        && (r.backing.cpu_address.is_none()
                            || r.unsnapshotted
                            || self.memory.images[&serial].progress.pending())
                })
                .map(|_| serial)
        })
    }

    pub(in crate::native) fn pending_readback_bytes(&self) -> u64 {
        // Resident dirtiness is not host staging. Internal recording budgets
        // must not force every GPU result through RAM merely because it is big.
        self.open
            .accepted
            .publications
            .iter()
            .map(|w| w.retained_bytes())
            .chain(self.open.accepted.faults.iter().map(|w| w.retained_bytes()))
            .chain(self.open.faults.iter().map(|w| w.retained_bytes()))
            .fold(
                self.open
                    .publications
                    .retained_bytes()
                    // Retained scratch is charged to bridge admission, but it
                    // is not a pending readback that a prefix can release.
                    .saturating_add(self.bridge_scratch.pending_bytes()),
                u64::saturating_add,
            )
    }

    pub(in crate::native) fn materialize_texture_span(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        offset: u64,
        size: u64,
    ) -> Result<(), Error> {
        let requested = runtime.pool_catalog()?.storage_span(serial, offset, size)?;
        let owners = self.memory.backings.overlapping(&[requested]);
        for owner in owners {
            if self.dirty_texture_intersects(runtime, owner, &[requested])? {
                self.materialize_texture(runtime, owner)?;
            }
        }
        Ok(())
    }

    pub(in crate::native::replay) fn materialize_texture_words(
        &mut self,
        runtime: &DeviceSession,
        operands: &[Span],
    ) -> Result<(), Error> {
        for owner in self.memory.backings.overlapping(operands) {
            if self.dirty_texture_intersects(runtime, owner, operands)? {
                self.materialize_texture(runtime, owner)?;
            }
        }
        Ok(())
    }

    pub(in crate::native::replay::textures::resident) fn dirty_texture_intersects(
        &mut self,
        runtime: &DeviceSession,
        owner: u64,
        operands: &[Span],
    ) -> Result<bool, Error> {
        let resident = self.memory.images[&owner]
            .resident
            .as_ref()
            .ok_or(Error::Argument)?;
        if resident.dirty.is_empty() {
            return Ok(false);
        }
        let backing = resident.backing;
        let dirty = resident.dirty.clone();
        let coverage = self.texture_write_coverage(runtime, owner, &dirty)?;
        for operand in operands.iter().filter(|span| span_overlaps(span, &backing)) {
            // Allocation overlap only selects candidates. Padding, untouched
            // slices and texels owned by another alias need no image handoff.
            let bytes = usize::try_from(operand.size).map_err(|_| Error::Argument)?;
            let projected = super::overwrite::project(&[0..bytes], *operand, backing)?;
            if projected.iter().any(|range| {
                let at = coverage.partition_point(|texels| texels.end <= range.start);
                coverage
                    .get(at)
                    .is_some_and(|texels| texels.start < range.end)
            }) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::native) fn materialize_textures(
        &mut self,
        runtime: &DeviceSession,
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
        runtime: &DeviceSession,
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
            return Err(Error::blocked_on_replay(epoch));
        }
        timing.resource(
            serial,
            self.memory.images[&serial]
                .resident
                .as_ref()
                .map_or(0, |r| r.backing.size),
        );
        let writes = self.memory.images[&serial]
            .resident
            .as_ref()
            .map(|r| r.pending_writes.clone())
            .unwrap_or_default();
        // Retain ownership on failure. Never claim visibility after a failed
        // download or retire an image whose only current bytes are on the GPU.
        if let Some(resident) = self.memory.images[&serial]
            .resident
            .as_ref()
            .filter(|r| !r.dirty.is_empty())
        {
            if self.replay_can_retry(runtime)
                && (resident.unsnapshotted || self.memory.images[&serial].progress.pending())
            {
                return self.suspend_image_consumer(runtime, &[serial]);
            }
            if runtime.phase.recording()
                && resident.backing.cpu_address.is_some()
                && resident.unsnapshotted
            {
                self.cpu_materialization_required = true;
                self.memory
                    .images
                    .get_mut(&serial)
                    .unwrap()
                    .resident
                    .as_mut()
                    .unwrap()
                    .force_snapshot = true;
                return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
            }
            if resident.backing.cpu_address.is_some() && !resident.unsnapshotted {
                if !runtime.phase.canonical() {
                    if self.replay_can_retry(runtime) {
                        if let Some(epoch) = runtime.previous_span_epoch(&[resident.backing])? {
                            return Err(Error::blocked_on_replay(epoch));
                        }
                    } else {
                        timing.advance("prior-writer-completion");
                        runtime.wait_previous_writers(&[resident.backing])?;
                    }
                }
                if self.memory.images[&serial].progress.pending() {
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
                        .memory
                        .images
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
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<(), Error> {
        self.relinquish_texture_dirty_owner(runtime, serial)
    }

    pub(in crate::native::replay::textures) fn relinquish_texture_dirty_owner(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
    ) -> Result<(), Error> {
        if let Some(resident) = &mut self.memory.images.get_mut(&serial).unwrap().resident {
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
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        // Native loads/stores cannot pass guarded guest PTEs. Keep their GPU
        // owner until actual CPU admission or an explicit canonical consumer.
        // Unsupported guard backends retain the eager visibility boundary.
        let guarded = runtime.native_gpu_guard_active();
        let owners: Vec<_> = self
            .memory
            .backings
            .iter()
            .copied()
            .filter(|serial| {
                self.memory.images[serial]
                    .resident
                    .as_ref()
                    .is_some_and(|r| {
                        r.backing.cpu_address.is_some()
                            && r.unsnapshotted
                            && !r.dirty.is_empty()
                            && (!guarded || r.force_snapshot)
                    })
            })
            .collect();
        for serial in owners {
            let writes = self.memory.images[&serial]
                .resident
                .as_ref()
                .unwrap()
                .pending_writes
                .clone();
            let task = self.queue_texture_writeback(runtime, serial, &writes)?;
            self.open.publications.image(task)?;
            self.memory
                .images
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .unsnapshotted = false;
            self.memory
                .images
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .force_snapshot = false;
            self.memory
                .images
                .get_mut(&serial)
                .unwrap()
                .resident
                .as_mut()
                .unwrap()
                .pending_writes
                .clear();
            self.memory
                .images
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
