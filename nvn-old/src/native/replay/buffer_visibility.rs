//! Recorded writers become submitted only at flush; CPU visibility requires
//! actual hardware proof. GPU bindings consume their ordered buffer owners.
use super::{Error, Executor};
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native) fn cpu_release_required(&self, progress: &super::ReplayProgress) -> bool {
        !matches!(progress, super::ReplayProgress::Yielded(_))
            || self.cpu_materialization_required
            || !self.open.accepted.events.is_empty()
            || !self.open.reports.is_empty()
            || self.forced_texture_release()
    }

    pub(in crate::native) fn record_canonical_release(
        &mut self,
        runtime: &DeviceSession,
        include_device_only: bool,
    ) -> Result<(), Error> {
        self.snapshot_buffer_writes(runtime, include_device_only)?;
        self.snapshot_mapped_textures(runtime)?;
        Ok(())
    }

    /// All driver submission/binding happens in the owned loan, never State.
    #[track_caller]
    pub(in crate::native) fn finish_replay_recording(&mut self) -> Result<(), Error> {
        self.submit_owned_prefix("synchronous-prefix")
    }

    pub(super) fn submit_owned_prefix(&mut self, reason: &'static str) -> Result<(), Error> {
        let staged = self.detach_recording(Some(reason))?;
        self.flush_staged_replays(reason)?;
        let parts = staged.bind(self)?;
        self.open.accepted = parts.effects;
        Ok(())
    }

    pub(super) fn materialize_buffer_address(
        &mut self,
        runtime: &DeviceSession,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, size)?;
        self.buffer_span_read_barrier(runtime, &spans)
    }

    pub(super) fn buffer_span_read_barrier(
        &mut self,
        runtime: &DeviceSession,
        spans: &[crate::native::virtual_pool::Span],
    ) -> Result<(), Error> {
        self.buffer_span_read_dependencies(runtime, spans, false)?;
        if let Some(epoch) = runtime.previous_span_epoch(spans)? {
            if runtime.phase.recording() {
                return Err(Error::blocked_on_replay(epoch));
            }
        }
        if !runtime.phase.recording() && !runtime.phase.canonical() {
            runtime.wait_previous_writers(spans)?;
        }
        Ok(())
    }

    pub(super) fn canonical_buffer_span_read_barrier(
        &mut self,
        runtime: &DeviceSession,
        spans: &[crate::native::virtual_pool::Span],
    ) -> Result<(), Error> {
        self.buffer_span_read_dependencies(runtime, spans, false)?;
        runtime.canonical_byte_consumer_boundary(spans, runtime.phase.recording())
    }

    pub(super) fn canonical_texture_words(
        &mut self,
        runtime: &DeviceSession,
        spans: &[crate::native::virtual_pool::Span],
    ) -> Result<(), Error> {
        runtime.counter_span_dependency(spans)?;
        self.canonical_texture_word_data(runtime, spans)
    }

    pub(super) fn canonical_texture_word_data(
        &mut self,
        runtime: &DeviceSession,
        spans: &[crate::native::virtual_pool::Span],
    ) -> Result<(), Error> {
        self.buffer_span_read_dependencies(runtime, spans, true)?;
        self.materialize_texture_words(runtime, spans)?;
        runtime.canonical_byte_consumer_boundary(spans, true)
    }

    fn buffer_span_read_dependencies(
        &mut self,
        runtime: &DeviceSession,
        spans: &[crate::native::virtual_pool::Span],
        project_aliases: bool,
    ) -> Result<(), Error> {
        if runtime.phase.recording() {
            self.memory.pools.ensure_healthy(runtime)?;
            let mut snapshot = false;
            let mut frozen = None;
            for pool in self.memory.pools.overlapping(spans) {
                let (needed, epoch) = pool.shadow.pending_cpu_read(spans)?;
                snapshot |= needed;
                if let Some(epoch) = epoch {
                    frozen = Some(frozen.map_or(
                        epoch,
                        |old: crate::native::ReplayEpoch| {
                            if old.0 >= epoch.0 { old } else { epoch }
                        },
                    ));
                }
            }
            if snapshot {
                self.cpu_materialization_required = true;
                self.cpu_buffer_reads.extend_from_slice(spans);
                if project_aliases {
                    // Shadow can find a writer in a different CPU wrapper.
                    // Its release selector is backing-relative, so carry the
                    // same exact word in each alias's coordinates as well.
                    for span in spans.iter().filter(|span| span.cpu_address.is_some()) {
                        self.cpu_buffer_reads.extend(
                            runtime
                                .gpu_write_alias_spans(span.serial, span.offset, span.size)?
                                .into_iter()
                                .filter(|alias| alias.serial != span.serial),
                        );
                    }
                }
                let epoch = runtime.active_replay_epoch()?;
                self.observe_clear_dependency("buffer-current-writer", None, epoch, None);
                return Err(Error::blocked_on_replay(epoch));
            }
            if let Some(epoch) = frozen {
                // The readback already exists. Await its actual canonical job,
                // not another empty current epoch or the original store's epoch.
                self.observe_clear_dependency(
                    "buffer-frozen-publication",
                    None,
                    epoch,
                    Some(epoch),
                );
                return Err(Error::blocked_on_replay(epoch));
            }
        }
        self.buffer_alias_dependency(runtime, spans, None)?;
        runtime.canonical_consumer_boundary(spans, runtime.phase.recording())?;
        Ok(())
    }

    pub(in crate::native) fn complete_gpu_prefix(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        self.publish_canonical_prefix(runtime, true)
    }

    pub(in crate::native) fn publish_canonical_prefix(
        &mut self,
        runtime: &DeviceSession,
        include_device_only: bool,
    ) -> Result<(), Error> {
        self.record_canonical_release(runtime, include_device_only)?;
        self.complete_recorded_prefix(runtime)
    }

    pub(in crate::native) fn publish_buffer_prefix(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        // Unguarded CPU access and lifecycle releases cannot leave mutable
        // native guest backing behind a deferred buffer owner.
        self.snapshot_buffer_writes(runtime, true)?;
        if !self.open.publications.has_buffers()
            && !self
                .open
                .accepted
                .publications
                .iter()
                .any(|write| write.is_buffer())
        {
            return Ok(());
        }
        self.complete_recorded_prefix(runtime)
    }

    pub(in crate::native) fn publish_cpu_buffer_ranges(
        &mut self,
        runtime: &DeviceSession,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        if !runtime.native_gpu_guard_active() {
            return self.publish_buffer_prefix(runtime);
        }
        self.memory.pools.ensure_healthy(runtime)?;
        self.snapshot_buffer_cpu_ranges(runtime, ranges)?;
        if !self.open.publications.has_buffers()
            && !self
                .open
                .accepted
                .publications
                .iter()
                .any(|write| write.is_buffer())
        {
            return Ok(());
        }
        self.complete_recorded_prefix(runtime)
    }

    pub(super) fn complete_recorded_prefix(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        // CPU visibility seals this prefix and returns the renderer. The
        // completion worker performs the hardware wait and canonical apply.
        if runtime.phase.deferred() {
            return Ok(());
        }
        let mut spans = self.open.publications.spans()?;
        for publication in &self.open.accepted.publications {
            spans.extend_from_slice(publication.spans());
        }
        runtime.canonical_consumer_boundary(&spans, self.can_suspend_image_consumer(runtime))?;
        self.finish_replay_recording()?;
        if let Some(token) = self.gpu.submitted() {
            let completed = self.gpu.wait_submitted(token).map_err(Error::Renderer)?;
            self.validate_storage_faults(runtime, &completed)?;
            super::canonical::apply_audited_prefix(
                &self.open.accepted.publications,
                runtime,
                &completed,
                &mut self.audit,
            )?;
            super::textures::traffic::completed(completed);
        } else if !self.open.accepted.publications.is_empty()
            || !self.open.accepted.faults.is_empty()
        {
            return Err(Error::Argument);
        }
        self.open.accepted.publications.clear();
        Ok(())
    }

    /// Seal recorded canonical snapshots without waiting for the device.
    pub(in crate::native) fn take_deferred_prefix(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<
        (
            Option<super::staging::SubmittedPrefix>,
            super::VisibilityTextures,
        ),
        Error,
    > {
        let textures = std::mem::take(&mut self.deferred_textures);
        if self.open.publications.is_empty()
            && self.open.accepted.publications.is_empty()
            && self.open.faults.is_empty()
            && self.open.accepted.faults.is_empty()
        {
            if !textures.is_empty() {
                return Err(Error::Argument.context("deferred texture snapshots were not recorded"));
            }
            return Ok((None, textures));
        }
        // Canonical texture publication changes backing bytes, not existing
        // native buffer contents. Preserve the image-producer subindex too.
        self.register_recorded_publications(runtime)?;
        let staged = self.detach_recording(Some("deferred-cpu-publication"))?;
        self.flush_staged_replays("deferred-cpu-publication")?;
        let parts = staged.bind(self)?;
        if parts.token.is_none()
            && (!parts.effects.publications.is_empty() || !parts.effects.faults.is_empty())
        {
            return Err(Error::Argument);
        }
        if parts.effects.publications.is_empty() && parts.effects.faults.is_empty() {
            if !textures.is_empty() {
                return Err(Error::Argument.context("deferred texture snapshots were not sealed"));
            }
            return Ok((None, textures));
        }
        Ok((Some(parts), textures))
    }
}

impl DeviceSession {
    pub(in crate::native) fn materialize_native_buffer_visibility(
        &mut self,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let result = renderer.publish_cpu_buffer_ranges(self, ranges);
        self.renderer = Some(renderer);
        result
    }

    pub(in crate::native) fn materialize_canonical_prefix(
        &mut self,
        include_device_only: bool,
    ) -> Result<(), Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let result = renderer.publish_canonical_prefix(self, include_device_only);
        self.renderer = Some(renderer);
        result?;
        if include_device_only {
            self.materialize_textures()?;
        }
        Ok(())
    }
}
