//! Per-job immutable recording ownership, independent of physical submit groups.
use super::{Error, Executor, ReplayProgress, Runtime, counter, pools, storage_fault, textures};
use std::sync::{Arc, Mutex};
mod faults;
pub(in crate::native) use faults::RecordedFaults;

pub(in crate::native) struct SubmittedReplayParts {
    pub token: Option<vk::Submitted>,
    pub waiter: vk::CompletionWaiter,
    pub writes: Vec<pools::BufferWriteback>,
    pub images: Vec<textures::ImageWriteback>,
    pub faults: Vec<storage_fault::Submitted>,
    pub counters: Vec<counter::Submitted>,
    pub events: Vec<crate::record::SignalEvent>,
    pub canonical: bool,
}

pub(in crate::native) struct RecordedReplay {
    receipt: Option<vk::SealedBatch>,
    writes: Vec<pools::RecordedBufferWriteback>,
    images: Vec<textures::RecordedImageWriteback>,
    faults: Arc<Mutex<RecordedFaults>>,
    fault_bytes: u64,
    counters: Option<vk::RecordedCounters>,
    reports: std::collections::VecDeque<counter::Report>,
    parts: SubmittedReplayParts,
    continue_allowed: bool,
}

impl RecordedReplay {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.writes
            .iter()
            .map(|write| write.bytes)
            .chain(self.images.iter().map(|image| image.retained_bytes()))
            .chain(self.parts.writes.iter().map(|write| write.retained_bytes()))
            .chain(self.parts.images.iter().map(|image| image.retained_bytes()))
            .fold(self.fault_bytes, u64::saturating_add)
    }

    pub(in crate::native) fn continue_allowed(&self) -> bool {
        self.continue_allowed
    }

    /// Binding requires successful hardware acceptance and publication callbacks,
    /// not merely sealing or a later renderer-wide last-submission value.
    pub(in crate::native) fn bind(
        mut self,
        renderer: &mut Executor,
    ) -> Result<SubmittedReplayParts, Error> {
        let batch = self
            .receipt
            .as_ref()
            .map(|receipt| receipt.submitted())
            .transpose()
            .map_err(Error::Renderer)?;
        if let Some(batch) = batch {
            renderer.native_pointer_reads.bind(Some(batch))?;
            renderer.bridge_scratch.bind(batch)?;
            textures::traffic::submitted(batch);
            self.parts.token = Some(batch.submitted());
            for recorded in self.writes {
                self.parts.writes.push(recorded.bind(batch)?);
            }
            for recorded in self.images {
                self.parts.images.push(recorded.bind(batch)?);
            }
            if let Some(recorded) = self.counters {
                self.parts.counters.push(counter::Submitted {
                    queries: batch.bind_counters(recorded).map_err(Error::Renderer)?,
                    reports: self.reports,
                });
            } else if !self.reports.is_empty() {
                return Err(Error::Argument);
            }
        } else if !self.writes.is_empty()
            || !self.images.is_empty()
            || self.counters.is_some()
            || !self.reports.is_empty()
        {
            return Err(Error::Argument);
        } else {
            self.parts.token = renderer.gpu.submitted();
        }
        self.parts.faults = self
            .faults
            .lock()
            .map_err(|_| Error::Argument)?
            .take_submitted()?;
        Ok(self.parts)
    }
}

impl Executor {
    pub(in crate::native) fn recording_batch_allowed(&self) -> bool {
        !self.audit.enabled() && self.visual_capture.is_none()
    }

    pub(in crate::native) fn flush_staged_replays(&mut self) -> Result<(), Error> {
        self.gpu.flush_recorded().map_err(Error::Renderer)?;
        Ok(())
    }

    pub(super) fn detach_recording(
        &mut self,
        continue_allowed: bool,
    ) -> Result<RecordedReplay, Error> {
        let receipt = self.gpu.seal_recorded().map_err(Error::Renderer)?;
        let mut parts = self.take_submitted_parts();
        let faults = RecordedFaults::new(
            receipt.clone(),
            std::mem::take(&mut self.recorded_storage_faults),
            std::mem::take(&mut parts.faults),
        );
        let fault_bytes = faults.retained_bytes();
        Ok(RecordedReplay {
            receipt,
            writes: std::mem::take(&mut self.recorded_buffer_writebacks),
            images: std::mem::take(&mut self.recorded_image_writebacks),
            faults: Arc::new(Mutex::new(faults)),
            fault_bytes,
            counters: self.gpu.take_recorded_counters(),
            reports: std::mem::take(&mut self.counter_reports),
            parts,
            continue_allowed,
        })
    }

    fn take_submitted_parts(&mut self) -> SubmittedReplayParts {
        SubmittedReplayParts {
            token: self.gpu.submitted(),
            waiter: self.gpu.completion_waiter(),
            writes: std::mem::take(&mut self.buffer_writebacks),
            images: std::mem::take(&mut self.image_writebacks),
            faults: std::mem::take(&mut self.storage_faults),
            counters: std::mem::take(&mut self.submitted_counters),
            events: std::mem::take(&mut self.release_events),
            canonical: std::mem::take(&mut self.canonical_release_pending),
        }
    }
}

impl Runtime {
    pub(in crate::native) fn stage_replay_prefix(
        &mut self,
        progress: &ReplayProgress,
    ) -> Result<RecordedReplay, Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let result = (|| {
            let continue_allowed = matches!(progress, ReplayProgress::Complete)
                && renderer.release_events.is_empty()
                && renderer.counter_reports.is_empty()
                && renderer
                    .submitted_counters
                    .iter()
                    .all(|counters| counters.reports.is_empty())
                && !renderer.cpu_materialization_required
                && !renderer.forced_texture_release();
            let release = renderer.cpu_release_required(progress);
            if release {
                renderer.record_canonical_release(self, false)?;
            }
            renderer.canonical_release_pending = release;
            let staged = renderer.detach_recording(continue_allowed)?;
            staged
                .faults
                .lock()
                .map_err(|_| Error::Argument)?
                .register(self.active_replay_epoch()?);
            self.asynchronous
                .recorded_faults
                .push(staged.faults.clone());
            renderer.cpu_materialization_required = false;
            renderer.cpu_buffer_reads.clear();
            Ok(staged)
        })();
        self.renderer = Some(renderer);
        result
    }
}
