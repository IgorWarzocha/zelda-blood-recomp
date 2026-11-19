//! Per-job immutable recording ownership, independent of physical submit groups.
use super::{Error, Executor, ReplayProgress, canonical, counter, storage_fault, textures};
use crate::native::DeviceSession;
use crate::native::asynchronous::JoinedVisibility;
use std::sync::{Arc, Mutex};
mod faults;
pub(in crate::native) use faults::RecordedFaults;

pub(in crate::native) struct SubmittedReplayParts {
    pub token: Option<vk::Submitted>,
    pub waiter: vk::CompletionWaiter,
    pub publications: Vec<canonical::Publication>,
    pub faults: Vec<storage_fault::Submitted>,
    pub counters: Vec<counter::Submitted>,
    pub events: Vec<crate::record::SignalEvent>,
    pub canonical: bool,
    pub joined_visibility: Option<JoinedVisibility>,
}

pub(in crate::native) struct RecordedReplay {
    receipt: Option<vk::SealedBatch>,
    predecessor: Option<vk::SealedBatch>,
    publications: canonical::Recorded,
    faults: Arc<Mutex<RecordedFaults>>,
    fault_bytes: u64,
    counters: Option<vk::RecordedCounters>,
    reports: std::collections::VecDeque<counter::Report>,
    parts: SubmittedReplayParts,
    boundary: Option<&'static str>,
}

impl RecordedReplay {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.parts
            .publications
            .iter()
            .map(|write| write.retained_bytes())
            .fold(
                self.fault_bytes
                    .saturating_add(self.publications.retained_bytes()),
                u64::saturating_add,
            )
    }

    pub(in crate::native) fn boundary(&self) -> Option<&'static str> {
        self.boundary
    }

    pub(in crate::native) fn recorded(&self) -> Option<vk::Recorded> {
        self.receipt.as_ref().map(vk::SealedBatch::recorded)
    }

    pub(in crate::native) fn has_cpu_results(&self) -> bool {
        !self.publications.is_empty()
            || !self.parts.publications.is_empty()
            || !self.parts.events.is_empty()
            || !self.reports.is_empty()
            || self
                .parts
                .counters
                .iter()
                .any(|counters| !counters.reports.is_empty())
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
            canonical::append(&mut self.parts.publications, self.publications.bind(batch)?)?;
            if let Some(recorded) = self.counters {
                self.parts.counters.push(counter::Submitted {
                    queries: batch.bind_counters(recorded).map_err(Error::Renderer)?,
                    reports: self.reports,
                });
            } else if !self.reports.is_empty() {
                return Err(Error::Argument);
            }
        } else if !self.publications.is_empty()
            || self.counters.is_some()
            || !self.reports.is_empty()
        {
            return Err(Error::Argument);
        } else if let Some(predecessor) = self.predecessor {
            // This job issued no body. Retain only the prefix which existed
            // when it detached, never later jobs accepted by the grouped flush.
            self.parts.token = Some(
                predecessor
                    .submitted()
                    .map_err(Error::Renderer)?
                    .submitted(),
            );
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
    pub(super) fn register_recorded_publications(
        &self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        let mut spans = self.recorded_publications.spans()?;
        let mut images = self.recorded_publications.image_spans()?;
        for publication in &self.publications {
            spans.extend_from_slice(publication.spans());
            if !publication.is_buffer() {
                images.extend_from_slice(publication.spans());
            }
        }
        if spans.is_empty() {
            return Ok(());
        }
        runtime.register_canonical_publications(runtime.active_replay_epoch()?, &spans, &images)
    }

    pub(in crate::native) fn recording_batch_allowed(&self) -> bool {
        !self.audit.enabled() && self.visual_capture.is_none()
    }

    #[track_caller]
    pub(in crate::native) fn flush_staged_replays(
        &mut self,
        reason: &'static str,
    ) -> Result<(), Error> {
        self.gpu.flush_staged(reason).map_err(Error::Renderer)?;
        self.workload.observe_submission(self.gpu.submitted());
        Ok(())
    }

    pub(super) fn detach_recording(
        &mut self,
        boundary: Option<&'static str>,
    ) -> Result<RecordedReplay, Error> {
        let receipt = self.gpu.seal_recorded().map_err(Error::Renderer)?;
        if let Some(receipt) = &receipt {
            self.freeze_native_pointer_reads(receipt.recorded())?;
        }
        // A bodyless job has no native enqueue to amortise. Commit its logical
        // progress before recording another job: an event-only queue can wake
        // guest producers while an unrelated queue prepares its next body.
        let boundary = boundary.or_else(|| receipt.is_none().then_some("bodyless-progress"));
        let predecessor = if receipt.is_none() {
            self.gpu.sealed_batch()
        } else {
            None
        };
        let mut parts = self.take_submitted_parts();
        let faults = RecordedFaults::new(
            receipt.clone(),
            std::mem::take(&mut self.recorded_storage_faults),
            std::mem::take(&mut parts.faults),
        );
        let fault_bytes = faults.retained_bytes();
        Ok(RecordedReplay {
            receipt,
            predecessor,
            publications: std::mem::take(&mut self.recorded_publications),
            faults: Arc::new(Mutex::new(faults)),
            fault_bytes,
            counters: self.gpu.take_recorded_counters(),
            reports: std::mem::take(&mut self.counter_reports),
            parts,
            boundary,
        })
    }

    fn take_submitted_parts(&mut self) -> SubmittedReplayParts {
        SubmittedReplayParts {
            token: self.gpu.submitted(),
            waiter: self.gpu.completion_waiter(),
            publications: std::mem::take(&mut self.publications),
            faults: std::mem::take(&mut self.storage_faults),
            counters: std::mem::take(&mut self.submitted_counters),
            events: std::mem::take(&mut self.release_events),
            canonical: std::mem::take(&mut self.canonical_release_pending),
            joined_visibility: None,
        }
    }
}

impl DeviceSession {
    pub(in crate::native) fn stage_replay_prefix(
        &mut self,
        progress: &ReplayProgress,
    ) -> Result<RecordedReplay, Error> {
        let mut renderer = self.renderer.take().ok_or(Error::Argument)?;
        let result = (|| {
            let boundary = progress.suspension_reason().or_else(|| {
                if !renderer.release_events.is_empty() {
                    Some("event-release")
                } else if !renderer.counter_reports.is_empty()
                    || renderer
                        .submitted_counters
                        .iter()
                        .any(|c| !c.reports.is_empty())
                {
                    Some("counter-publication")
                } else if renderer.cpu_materialization_required {
                    Some("cpu-materialization")
                } else if renderer.forced_texture_release() {
                    Some("texture-publication")
                } else {
                    None
                }
            });
            let release = renderer.cpu_release_required(progress);
            if release {
                renderer.record_canonical_release(self, false)?;
            }
            // Append to this existing body, never issue an extra body for the
            // join. A scoped publication does not turn a yield into an epoch
            // release, and the broker still owns native PTE release.
            let mut joined_visibility = None;
            if renderer.recording_batch_allowed()
                && let Some(tail) = renderer.gpu.recorded()
                && renderer.recording_attention_pending(self)
                && self.native_gpu_guard_active()
                && let Some(visibility) = self.join_waiting_cpu_visibility()?
            {
                let bytes = renderer.snapshot_joined_visibility(self, &visibility.ranges, tail)?;
                if bytes != 0 {
                    platform::frame_trace::event(
                        if visibility.native_fault {
                            "cpu_native_fault_prefix"
                        } else {
                            "cpu_copy_prefix"
                        },
                        format_args!(
                            "access={} epoch={} bytes={bytes}",
                            visibility.id, visibility.epoch.0
                        ),
                    );
                    joined_visibility = Some(visibility);
                }
            }
            // An actual canonical result is a CPU publication boundary. Accept
            // this body before another job can require its non-restartable
            // canonical consumer; GPU-resident jobs still share submit groups.
            let boundary = boundary.or_else(|| {
                (!renderer.recorded_publications.is_empty() || !renderer.publications.is_empty())
                    .then_some("canonical-publication")
            });
            renderer.canonical_release_pending = release;
            renderer.register_recorded_publications(self)?;
            let mut staged = renderer.detach_recording(boundary)?;
            staged.parts.joined_visibility = joined_visibility;
            // Unlike an inline physical flush, this ends the preparation loan.
            // Its tail prologue is frozen; a retry must seed its inputs afresh.
            renderer.queued_input_scope = None;
            staged
                .faults
                .lock()
                .map_err(|_| Error::Argument)?
                .register(self.active_replay_epoch()?);
            self.recorded_faults.push(staged.faults.clone());
            renderer.cpu_materialization_required = false;
            renderer.cpu_buffer_reads.clear();
            Ok(staged)
        })();
        self.renderer = Some(renderer);
        result
    }
}
