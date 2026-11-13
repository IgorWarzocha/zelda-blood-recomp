//! Recorded writers become submitted only at flush; CPU visibility requires
//! actual hardware proof. GPU bindings consume their ordered buffer owners.
use super::{Error, Executor, Runtime};

impl Executor {
    pub(in crate::native) fn cpu_release_required(&self, progress: &super::ReplayProgress) -> bool {
        !matches!(progress, super::ReplayProgress::Yielded)
            || self.cpu_materialization_required
            || !self.release_events.is_empty()
            || !self.counter_reports.is_empty()
            || self.forced_texture_release()
    }

    pub(in crate::native) fn record_canonical_release(
        &mut self,
        runtime: &Runtime,
        include_device_only: bool,
    ) -> Result<(), Error> {
        self.snapshot_buffer_writes(include_device_only)?;
        self.snapshot_mapped_textures(runtime)?;
        Ok(())
    }

    pub(in crate::native) fn submitted_replay(
        &mut self,
    ) -> (
        Option<vk::Submitted>,
        vk::CompletionWaiter,
        Vec<super::pools::BufferWriteback>,
        Vec<super::textures::ImageWriteback>,
        Vec<super::storage_fault::Submitted>,
        Option<super::counter::Submitted>,
        Vec<crate::record::SignalEvent>,
        bool,
    ) {
        let writes = std::mem::take(&mut self.buffer_writebacks);
        (
            self.gpu.submitted(),
            self.gpu.completion_waiter(),
            writes,
            std::mem::take(&mut self.image_writebacks),
            std::mem::take(&mut self.storage_faults),
            self.submitted_counters.take(),
            std::mem::take(&mut self.release_events),
            std::mem::take(&mut self.canonical_release_pending),
        )
    }

    /// All driver submission/binding happens in the owned loan, never State.
    pub(in crate::native) fn finish_replay_recording(&mut self) -> Result<(), Error> {
        self.gpu.flush_recorded().map_err(Error::Renderer)?;
        self.native_pointer_reads.bind(self.gpu.submitted_batch())?;
        if let Some(batch) = self.gpu.submitted_batch() {
            super::textures::traffic::submitted(batch);
            self.bridge_scratch.bind(batch)?;
        }
        if let Some(recorded) = self.gpu.take_recorded_counters() {
            let batch = self.gpu.submitted_batch().ok_or(Error::Argument)?;
            self.submitted_counters = Some(super::counter::Submitted {
                queries: batch.bind_counters(recorded).map_err(Error::Renderer)?,
                reports: std::mem::take(&mut self.counter_reports),
            });
        } else if !self.counter_reports.is_empty() {
            return Err(Error::Argument);
        }
        if !self.recorded_buffer_writebacks.is_empty()
            || !self.recorded_image_writebacks.is_empty()
            || !self.recorded_storage_faults.is_empty()
        {
            let batch = self.gpu.submitted_batch().ok_or(Error::Argument)?;
            for recorded in std::mem::take(&mut self.recorded_buffer_writebacks) {
                self.buffer_writebacks.push(recorded.bind(batch)?);
            }
            for recorded in std::mem::take(&mut self.recorded_image_writebacks) {
                self.image_writebacks.push(recorded.bind(batch)?);
            }
            for recorded in std::mem::take(&mut self.recorded_storage_faults) {
                self.storage_faults.push(recorded.bind(batch)?);
            }
        }
        Ok(())
    }

    pub(super) fn materialize_buffer_address(
        &mut self,
        runtime: &Runtime,
        address: u64,
        size: u64,
    ) -> Result<(), Error> {
        let spans = runtime.gpu_spans(address, size)?;
        self.buffer_span_read_barrier(runtime, &spans)
    }

    pub(super) fn buffer_span_read_barrier(
        &mut self,
        runtime: &Runtime,
        spans: &[crate::native::virtual_pool::Span],
    ) -> Result<(), Error> {
        if runtime.replay_recording {
            self.pools.ensure_healthy(runtime)?;
            for pool in self.pools.overlapping(spans) {
                if pool.shadow.pending_epoch(spans)?.is_some() {
                    self.cpu_materialization_required = true;
                    self.cpu_buffer_reads.extend_from_slice(spans);
                    return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
                }
            }
        }
        self.buffer_alias_dependency(runtime, spans, None)?;
        if runtime.previous_span_epoch(spans)?.is_some() {
            if runtime.replay_recording {
                self.cpu_materialization_required = true;
                return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
            }
        }
        if !runtime.replay_recording && !runtime.canonical_completion {
            runtime.wait_previous_writers(spans)?;
        }
        Ok(())
    }

    pub(in crate::native) fn complete_gpu_prefix(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        self.publish_canonical_prefix(runtime, true)
    }

    pub(in crate::native) fn publish_canonical_prefix(
        &mut self,
        runtime: &Runtime,
        include_device_only: bool,
    ) -> Result<(), Error> {
        self.record_canonical_release(runtime, include_device_only)?;
        self.complete_recorded_prefix(runtime)
    }

    pub(in crate::native) fn publish_buffer_prefix(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        // Unguarded CPU access and lifecycle releases cannot leave mutable
        // native guest backing behind a deferred buffer owner.
        self.snapshot_buffer_writes(true)?;
        if self.recorded_buffer_writebacks.is_empty() && self.buffer_writebacks.is_empty() {
            return Ok(());
        }
        self.complete_recorded_prefix(runtime)
    }

    pub(in crate::native) fn publish_cpu_buffer_ranges(
        &mut self,
        runtime: &Runtime,
        ranges: &[(u64, u64)],
    ) -> Result<(), Error> {
        if !runtime.native_gpu_guard_active() {
            return self.publish_buffer_prefix(runtime);
        }
        self.pools.ensure_healthy(runtime)?;
        self.snapshot_buffer_cpu_ranges(ranges)?;
        if self.recorded_buffer_writebacks.is_empty() && self.buffer_writebacks.is_empty() {
            return Ok(());
        }
        self.complete_recorded_prefix(runtime)
    }

    fn complete_recorded_prefix(&mut self, runtime: &Runtime) -> Result<(), Error> {
        self.finish_replay_recording()?;
        if let Some(token) = self.gpu.submitted() {
            let completed = self.gpu.wait_submitted(token).map_err(Error::Renderer)?;
            self.validate_storage_faults(runtime, &completed)?;
            super::pools::BufferWriteback::apply_completed_prefix(
                &self.buffer_writebacks,
                runtime,
                &completed,
            )?;
            for image in &self.image_writebacks {
                image.apply(runtime, &completed)?;
            }
            super::textures::traffic::completed(completed);
        } else if !self.buffer_writebacks.is_empty()
            || !self.image_writebacks.is_empty()
            || !self.storage_faults.is_empty()
        {
            return Err(Error::Argument);
        }
        self.buffer_writebacks.clear();
        self.image_writebacks.clear();
        Ok(())
    }
}

impl Runtime {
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
