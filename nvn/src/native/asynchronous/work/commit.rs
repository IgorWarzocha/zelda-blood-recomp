//! Accepted bodies enter the ordered canonical completion queue per logical job.
use super::*;

impl Runtime {
    pub fn commit_replay_work(&mut self, completion: ReplayCompletion) -> Result<(), Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("replay-commit", "return-renderer");
        let ReplayCompletion { work, result } = completion;
        let mut work = work;
        if self.loan_epoch != Some(work.first_epoch) {
            self.fault_pending_writes(Error::Argument);
            return Err(Error::Argument);
        }
        // Expose the renderer to the normal *locked* admission checks. Only
        // the actual end of this handoff makes it available to the frontend.
        self.renderer = work.runtime.renderer.take();
        for (queue, registers) in work.channels.drain(..) {
            let channel = self
                .asynchronous
                .queues
                .get_mut(&queue)
                .ok_or(Error::Argument)?;
            debug_assert!(channel.registers.is_none());
            channel.registers = Some(registers);
        }
        self.frame_dump = work.runtime.frame_dump.take();
        self.replay_ns = work.runtime.replay_ns;
        self.loan_epoch = None;
        self.asynchronous.recording_packet_epoch = None;
        timing.advance("validate-finished");
        let finished = match result {
            Ok(finished) => finished,
            Err(error) => {
                self.return_loan_jobs(work.jobs);
                self.fault_replay_with(&error);
                return Err(error.context(format!(
                    "owned replay batch, first epoch {}",
                    work.first_epoch.0
                )));
            }
        };
        if finished.is_empty()
            || finished.len() > work.jobs.len()
            || work.jobs.iter().zip(&finished).any(|(entry, done)| {
                entry.admission.is_none()
                    || done
                        .parts
                        .effects
                        .counters
                        .iter()
                        .any(|counter| counter.queries.scope() != entry.queue)
            })
        {
            self.return_loan_jobs(work.jobs);
            self.fault_replay_with(&Error::Argument);
            return Err(Error::Argument);
        }
        timing.advance("return-unused-jobs");
        let unused = work.jobs.split_off(finished.len());
        self.return_loan_jobs(unused);
        let mut pending: VecDeque<_> = work.jobs.into_iter().zip(finished).collect();
        while let Some((mut entry, done)) = pending.pop_front() {
            timing.advance("register-prefix");
            if let Err(error) = self.register_prefix(&entry, &done) {
                let mut remaining = vec![entry];
                remaining.extend(pending.into_iter().map(|(entry, _)| entry));
                self.return_loan_jobs(remaining);
                self.fault_replay_with(&error);
                return Err(error);
            }
            timing.advance("retain-submitted");
            let complete = matches!(done.progress, ReplayProgress::Complete);
            let epoch = entry.admission.ok_or(Error::Argument)?.epoch;
            let source_ticket = entry.job.ticket;
            if complete {
                entry.job.replay_writes = None;
                // Every receipt was bound only after the whole native group
                // (or an earlier explicit consumer prefix) was really accepted.
                self.asynchronous.native_submitted.insert(source_ticket);
            }
            let job = if complete {
                Some(entry.job)
            } else {
                self.asynchronous.return_replay_job(entry.queue, entry.job);
                None
            };
            self.retain_prefix(entry.queue, source_ticket, epoch, job, done);
        }
        Ok(())
    }

    fn retain_prefix(
        &mut self,
        queue: u64,
        source_ticket: u64,
        epoch: ReplayEpoch,
        job: Option<Job>,
        done: Finished,
    ) {
        let present = job
            .as_ref()
            .is_some_and(|job| matches!(job.kind, Kind::Present(_)));
        let token = done.parts.token;
        let canonical = done.parts.effects.canonical;
        platform::frame_trace::event(
            "job_native_binding",
            format_args!(
                "queue={queue} ticket={source_ticket} epoch={} token={token:?} canonical={canonical} present={present}",
                epoch.0
            ),
        );
        use super::super::completion::Origin;
        let origin = match job {
            Some(job) => Origin::Finished {
                job: Box::new(job),
                presentation: done.presentation,
            },
            None => Origin::Partial {
                ticket: source_ticket,
            },
        };
        self.asynchronous.enqueue_receipt(epoch, origin, done.parts);
    }

    pub(super) fn return_loan_jobs(&mut self, jobs: Vec<ReplayJob>) {
        for entry in jobs.into_iter().rev() {
            self.asynchronous.return_replay_job(entry.queue, entry.job);
        }
    }

    fn register_prefix(&self, entry: &ReplayJob, done: &Finished) -> Result<(), Error> {
        let epoch = entry.admission.ok_or(Error::Argument)?.epoch;
        let present_window = if done.presentation.is_some() {
            match &entry.job.kind {
                Kind::Present(present) => Some(present.window),
                _ => return Err(Error::Argument),
            }
        } else {
            None
        };
        self.record_submitted_cpu_publications(
            epoch,
            &done.parts.effects.publications,
            &done.parts.effects.counters,
            &done.parts.effects.events,
            present_window,
        )?;
        if let ReplayProgress::Waiting(wait) = done.progress {
            self.set_replay_event_wait(entry.queue, Some(wait))?;
        }
        self.observe_submitted_events(
            entry.queue,
            &entry.job,
            epoch,
            done.parts.token,
            &done.parts.effects.events,
        );
        Ok(())
    }
}
