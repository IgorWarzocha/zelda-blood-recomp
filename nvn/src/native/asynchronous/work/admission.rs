//! Admit only already-ready heads; batching never waits for a future producer.
use super::*;

impl Runtime {
    pub(super) fn replay_write_intervals(
        &self,
        queue: u64,
        job: &Job,
    ) -> Result<Vec<(u64, u64)>, Error> {
        let mut intervals = Vec::new();
        match &job.kind {
            Kind::Commands {
                sequence, commands, ..
            } => {
                let first = self
                    .renderer
                    .as_ref()
                    .ok_or(Error::Argument)?
                    .submission_cursor(queue, *sequence)?;
                // Executed releases retain their original prefix epoch. Giving
                // them this continuation's epoch would make unrelated long GPU
                // work block consumers of an already published event word.
                for command in commands.cpu_writes(first) {
                    match command {
                        Body::SignalEvent(signal) => {
                            let address = signal.storage.value();
                            intervals
                                .push((address, address.checked_add(4).ok_or(Error::Argument)?));
                        }
                        Body::ReportCounter(counter) => {
                            for span in self.gpu_spans(counter.address.value(), 16)? {
                                if let Some(base) = span.cpu_address {
                                    intervals.push((
                                        base,
                                        base.checked_add(span.size).ok_or(Error::Argument)?,
                                    ));
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            Kind::Present(present) if present.retained.is_some() || self.frame_dump.is_some() => {
                let address = present.window.checked_add(80).ok_or(Error::Argument)?;
                intervals.push((address, address.checked_add(8).ok_or(Error::Argument)?));
            }
            Kind::Present(_) => {}
        }
        Ok(intervals)
    }

    pub fn take_replay_work(&mut self) -> Result<Option<ReplayWork>, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("replay-admission", "readiness");
        if self.asynchronous.stopped || self.replay_in_flight() {
            return Ok(None);
        }
        self.ensure_replay_healthy()?;
        if self.cpu_visibility_waiting_for_renderer()? {
            return Ok(None);
        }
        let pending = self.asynchronous.submitted.len()
            + usize::from(self.asynchronous.completion_in_flight.is_some());
        if pending >= 32 || self.asynchronous.submitted_bytes >= 64 * 1024 * 1024 {
            return Ok(None);
        }
        timing.advance("retire-candidates");
        self.retire_texture_candidates()?;
        timing.advance("ready-head-selection");
        for head in self.asynchronous.replay_heads() {
            if !self.replay_head_ready(head)? {
                continue;
            }
            let job = self.asynchronous.replay_head(head)?;
            timing.advance("writer-admission");
            let intervals = self.replay_write_intervals(head.queue, job)?;
            let Some(epoch) = self.begin_pending_writes(&intervals)? else {
                timing.advance("ready-head-selection");
                continue;
            };
            timing.advance("batch-selection");
            let batchable = matches!(job.kind, Kind::Commands { .. })
                && self.frame_dump.is_none()
                && self
                    .renderer
                    .as_ref()
                    .ok_or(Error::Argument)?
                    .recording_batch_allowed();
            let job = self.asynchronous.take_replay_head(head)?;
            self.observe_gpu_wait_admission(&job);
            let mut jobs = vec![ReplayJob {
                queue: head.queue,
                epoch: Some(epoch),
                job,
            }];
            // Each extra job is only selected, not assigned an epoch or GPU
            // ownership yet. Its actual continuation cursor and CPU conflicts
            // are checked at execution, after earlier selected jobs complete.
            while batchable && jobs.len() < MAX_JOBS.min(32 - pending) {
                let mut next = None;
                for head in self.asynchronous.replay_heads() {
                    if self.replay_head_ready(head)? {
                        next = Some(head);
                        break;
                    }
                }
                let Some(head) = next else { break };
                let job = self.asynchronous.replay_head(head)?;
                if !matches!(job.kind, Kind::Commands { .. }) {
                    break;
                }
                let job = self.asynchronous.take_replay_head(head)?;
                self.observe_gpu_wait_admission(&job);
                jobs.push(ReplayJob {
                    queue: head.queue,
                    epoch: None,
                    job,
                });
            }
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
            self.asynchronous.in_flight = Some(epoch);
            self.asynchronous.in_flight_present = matches!(jobs[0].job.kind, Kind::Present(_));
            self.asynchronous.recording_packet_epoch =
                jobs.iter().map(|entry| entry.job.packet.epoch()).min();
            return Ok(Some(ReplayWork {
                runtime,
                first_epoch: epoch,
                jobs,
            }));
        }
        Ok(None)
    }
}
