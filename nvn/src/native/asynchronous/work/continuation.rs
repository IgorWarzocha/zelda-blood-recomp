//! Reuse the recording loan, not the previous prefix's writer authority.
use super::*;

impl Runtime {
    pub(super) fn continue_replay_feed(
        &mut self,
        mut work: Box<ReplayWork>,
    ) -> Result<Option<Box<ReplayWork>>, Error> {
        let entry = &mut work.jobs[0];
        let admission = match self.admit_feed_continuation(entry) {
            Ok(Some(admission)) => admission,
            result => {
                self.return_loan_jobs(work.jobs);
                if let Err(error) = result {
                    self.fault_replay_with(&error);
                    return Err(error);
                }
                return Ok(None);
            }
        };
        entry.admission = Some(admission);
        work.runtime.renderer = self.renderer.take();
        work.runtime
            .renderer
            .as_mut()
            .expect("continuation admitted with renderer")
            .begin_recording_loan(self.event_attention_generation());
        work.runtime.reclamation_generation = self.reclamation_generation;
        work.runtime.window_extent = self.window_extent;
        work.runtime.present_hooks = self.present_hooks;
        work.first_epoch = admission.epoch;
        work.selection_end = "feed-continuation";
        work.continuations_left -= 1;
        self.mark_replay_loan(&work);
        report();
        Ok(Some(work))
    }

    fn admit_feed_continuation(
        &mut self,
        entry: &mut ReplayJob,
    ) -> Result<Option<WriteAdmission>, Error> {
        if self.asynchronous.stopped || self.admissible_prefix_count().is_none() {
            return Ok(None);
        }
        self.ensure_replay_healthy()?;
        if self.cpu_visibility_waiting_for_renderer()? {
            return Ok(None);
        }
        let Some(renderer) = &self.renderer else {
            return Err(Error::Argument);
        };
        if self.frame_dump.is_some()
            || !renderer.recording_batch_allowed()
            || renderer.recording_attention_pending(self)
        {
            return Ok(None);
        }
        self.retire_texture_candidates()?;
        // An earlier ready head takes the ordinary scheduler path. No
        // reshuffling or speculative admission of later heads is necessary
        // to continue the oldest currently runnable ticket.
        let mut after = 0;
        while let Some(head) = self.asynchronous.next_head(after) {
            after = head.ticket;
            if head.ticket >= entry.job.ticket {
                break;
            }
            if self.replay_head_ready(head)? {
                return Ok(None);
            }
        }
        if !self.job_ready(&entry.job)?
            || !self
                .renderer
                .as_ref()
                .ok_or(Error::Argument)?
                .submission_ready(self, entry.queue)?
        {
            return Ok(None);
        }
        // Use the existing index and the live cursor/catalog check, and
        // reserve a fresh epoch under the writer coordinator. Do not reuse an
        // earlier CPU-conflict result. This job still owns its original packet;
        // dispatch re-adopts it against today's mutation watermark.
        self.admit_replay_writes(entry.queue, &mut entry.job)
    }
}

fn report() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static CONTINUED: AtomicU64 = AtomicU64::new(0);
    let continued = CONTINUED.fetch_add(1, Relaxed) + 1;
    if continued.is_power_of_two() {
        eprintln!(
            "nvn: same-ticket GPU feed continuations={continued}; accepted prefix queued for independent completion, next writer epoch admitted without a fresh renderer loan"
        );
    }
}
