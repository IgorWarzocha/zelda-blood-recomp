//! Record distinct bodies/prologues, then obtain one real accepted batch proof.
use super::*;

impl ReplayWork {
    /// No frontend/runtime mutex or guest-thread TLS is borrowed here.
    pub fn execute(mut self) -> ReplayCompletion {
        let executed =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.record_jobs()));
        let result = match executed {
            Ok(result) => result,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string panic");
                Err(Error::Unsupported(format!(
                    "owned GPU replay panicked: {message}; completion/frontiers withheld"
                )))
            }
        };
        let result = result.map_err(|error| self.runtime.pending_source_error(error));
        if let Err(error) = &result {
            self.runtime.fault_pending_writes(error.clone());
        }
        ReplayCompletion { work: self, result }
    }

    fn record_jobs(&mut self) -> Result<Vec<Finished>, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("replay-loan", "job-admission");
        let mut staged = Vec::new();
        let mut retained_bytes = 0u64;
        for entry in &mut self.jobs {
            timing.advance("job-admission");
            if entry.admission.is_none() {
                if self.runtime.cpu_visibility_waiting_for_renderer()? {
                    break;
                }
                // A selected earlier head can still own this queue's Pending
                // during lookahead. Only its completed replay makes this job's
                // authoritative cursor available; suspension stops the batch.
                entry.admission = self
                    .runtime
                    .admit_replay_writes(entry.queue, &mut entry.job)?;
                if entry.admission.is_none() {
                    break;
                }
            }
            let admission = entry.admission.ok_or(Error::Argument)?;
            let epoch = admission.epoch;
            // Lookahead may return selected heads without executing them. A
            // parked wait belongs to its queue until this actual admission.
            self.runtime.set_replay_event_wait(entry.queue, None)?;
            let trace = platform::frame_trace::Span::begin(
                "replay_job",
                format_args!(
                    "queue={} ticket={} epoch={} write_plan={} write_ranges={} write_ledger={}",
                    entry.queue,
                    entry.job.ticket,
                    epoch.0,
                    admission.plan,
                    admission.ranges,
                    admission.ledger
                ),
            );
            let recorded: Result<_, Error> = (|| {
                timing.advance("packet-adoption");
                self.runtime
                    .adopt_packet(std::mem::take(&mut entry.job.packet))?;
                timing.advance("counter-scope");
                self.runtime.begin_replay_counter_scope(entry.queue)?;
                timing.advance("execute-job");
                let progress = match &mut entry.job.kind {
                    Kind::Commands {
                        sequence, commands, ..
                    } => self.runtime.execute_replay(
                        entry.queue,
                        *sequence,
                        commands,
                        entry.job.modes,
                    ),
                    Kind::Present(present) => self.runtime.perform_present(entry.queue, present),
                }?;
                entry.job.blocked = match progress {
                    ReplayProgress::Blocked(epoch) => Some(epoch),
                    _ => None,
                };
                timing.advance("prefix-staging");
                let prefix = self.runtime.stage_replay_prefix(&progress)?;
                timing.advance("finish-write-ownership");
                self.runtime.finish_recording_writes(epoch)?;
                let presentation = self.runtime.asynchronous.present_result.take();
                Ok((progress, prefix, presentation))
            })();
            timing.advance("packet-release");
            let packet = self.runtime.release_packet();
            platform::frame_trace::event(
                "replay_result",
                format_args!(
                    "queue={} ticket={} epoch={} progress={:?}",
                    entry.queue,
                    entry.job.ticket,
                    epoch.0,
                    recorded.as_ref().map(|(progress, _, _)| progress)
                ),
            );
            drop(trace);
            timing.advance("continuation-bookkeeping");
            let recorded = match packet {
                Ok(packet) => {
                    entry.job.packet = packet;
                    recorded
                }
                Err(error) => recorded.and(Err(error)),
            }?;
            retained_bytes = retained_bytes.saturating_add(recorded.1.retained_bytes());
            let next = recorded.1.continue_allowed()
                && matches!(entry.job.kind, Kind::Commands { .. })
                && retained_bytes < MAX_RETAINED_BYTES
                && !self
                    .runtime
                    .renderer
                    .as_ref()
                    .ok_or(Error::Argument)?
                    .recording_attention_pending(&self.runtime);
            staged.push(recorded);
            if !next {
                break;
            }
        }
        if staged.is_empty() {
            return Err(Error::Argument);
        }
        timing.advance("flush-staged");
        let renderer = self.runtime.renderer.as_mut().ok_or(Error::Argument)?;
        // Internal consumers may already have submitted an earlier subset.
        // This flush accepts every remaining sealed body before any binding.
        renderer.flush_staged_replays()?;
        timing.advance("bind-receipts");
        let mut finished = Vec::with_capacity(staged.len());
        for (progress, prefix, presentation) in staged {
            finished.push(Finished {
                progress,
                parts: prefix.bind(renderer)?,
                presentation,
            });
        }
        timing.advance("completion-metadata");
        self.runtime.asynchronous.recorded_faults.clear();
        report_batch(finished.len());
        Ok(finished)
    }
}

fn report_batch(jobs: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static GROUPS: AtomicU64 = AtomicU64::new(0);
    static JOBS: AtomicU64 = AtomicU64::new(0);
    let total = JOBS.fetch_add(jobs as u64, Relaxed) + jobs as u64;
    let groups = GROUPS.fetch_add(1, Relaxed) + 1;
    if groups.is_power_of_two() {
        eprintln!(
            "nvn.replay_batch groups={groups} jobs={total} latest_jobs={jobs} max_jobs={MAX_JOBS}; distinct bodies and CPU prologues, actual accepted receipts, per-job physical/fault/canonical completion"
        );
    }
}
