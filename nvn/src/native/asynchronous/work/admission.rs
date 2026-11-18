//! Admit only already-ready heads; batching never waits for a future producer.
use super::*;

impl Runtime {
    pub fn take_replay_work(&mut self) -> Result<Option<Box<ReplayWork>>, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("replay-admission", "readiness");
        if self.asynchronous.stopped || self.replay_in_flight() {
            return Ok(None);
        }
        self.ensure_replay_healthy()?;
        if self.cpu_visibility_waiting_for_renderer()? {
            return Ok(None);
        }
        let Some(pending) = self.admissible_prefix_count() else {
            return Ok(None);
        };
        timing.advance("retire-candidates");
        self.retire_texture_candidates()?;
        timing.advance("ready-head-selection");
        for head in self.asynchronous.replay_heads() {
            if !self.replay_head_ready(head)? {
                continue;
            }
            let mut job = self.asynchronous.take_replay_head(head)?;
            timing.advance("writer-admission");
            let admission = match self.admit_replay_writes(head.queue, &mut job) {
                Ok(Some(admission)) => admission,
                Ok(None) => {
                    self.asynchronous.return_replay_job(head.queue, job);
                    timing.advance("ready-head-selection");
                    continue;
                }
                Err(error) => {
                    self.asynchronous.return_replay_job(head.queue, job);
                    return Err(error);
                }
            };
            timing.advance("batch-selection");
            let batchable = matches!(job.kind, Kind::Commands { .. })
                && self.frame_dump.is_none()
                && self
                    .renderer
                    .as_ref()
                    .ok_or(Error::Argument)?
                    .recording_batch_allowed();
            self.observe_gpu_wait_admission(&job);
            let mut jobs = vec![ReplayJob {
                queue: head.queue,
                admission: Some(admission),
                job,
            }];
            // Each extra job is only selected, not assigned an epoch or GPU
            // ownership yet. Its actual continuation cursor and CPU conflicts
            // are checked at execution, after earlier selected jobs complete.
            let selection_end = loop {
                if !batchable {
                    break "single-job-loan";
                }
                if jobs.len() >= MAX_JOBS.min(32 - pending) {
                    break "batch-job-budget";
                }
                let mut next = None;
                for head in self.asynchronous.replay_heads() {
                    if self.replay_head_ready(head)? {
                        next = Some(head);
                        break;
                    }
                }
                let Some(head) = next else {
                    break "no-ready-head";
                };
                let job = self.asynchronous.replay_head(head)?;
                if !matches!(job.kind, Kind::Commands { .. }) {
                    break "next-present";
                }
                let job = self.asynchronous.take_replay_head(head)?;
                self.observe_gpu_wait_admission(&job);
                jobs.push(ReplayJob {
                    queue: head.queue,
                    admission: None,
                    job,
                });
            };
            timing.advance("facade-construction");
            let mut runtime = self.replay_facade();
            timing.advance("renderer-handoff");
            runtime.replay_recording = true;
            runtime.present_hooks = self.present_hooks;
            runtime.window_extent = self.window_extent;
            runtime.replay_ns = self.replay_ns;
            runtime.frame_dump = self.frame_dump.take();
            runtime.renderer = self.renderer.take();
            // Capture while this Runtime still owns admission. A completion
            // committed before execute() starts must interrupt this loan too.
            runtime
                .renderer
                .as_mut()
                .ok_or(Error::Argument)?
                .begin_recording_loan(self.event_attention_generation());
            let work = Box::new(ReplayWork {
                runtime,
                first_epoch: admission.epoch,
                jobs,
                selection_end,
                continuations_left: (MAX_JOBS - 1) as u8,
            });
            self.mark_replay_loan(&work);
            return Ok(Some(work));
        }
        Ok(None)
    }

    pub(super) fn admissible_prefix_count(&self) -> Option<usize> {
        let pending = self.asynchronous.submitted.len()
            + usize::from(self.asynchronous.completion_in_flight.is_some());
        (pending < 32 && self.asynchronous.submitted_bytes < 64 * 1024 * 1024).then_some(pending)
    }

    pub(super) fn mark_replay_loan(&mut self, work: &ReplayWork) {
        self.asynchronous.in_flight = Some(work.first_epoch);
        self.asynchronous.in_flight_present = matches!(work.jobs[0].job.kind, Kind::Present(_));
        self.asynchronous.recording_packet_epoch =
            work.jobs.iter().map(|entry| entry.job.packet.epoch()).min();
    }
}
