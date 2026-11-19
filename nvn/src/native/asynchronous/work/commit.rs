//! Accepted bodies enter the ordered canonical completion queue per logical job.
use super::*;

impl Runtime {
    pub fn commit_replay_work(
        &mut self,
        completion: ReplayCompletion,
        allow_continuation: bool,
    ) -> Result<(bool, Option<Box<ReplayWork>>), Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("replay-commit", "return-renderer");
        let ReplayCompletion { work, result } = completion;
        let mut work = work;
        if self.asynchronous.in_flight != Some(work.first_epoch) {
            self.fault_pending_writes(Error::Argument);
            return Err(Error::Argument);
        }
        // Expose the renderer to the normal *locked* admission checks. Only
        // the actual end of this handoff makes it available to the frontend.
        self.renderer = work.runtime.renderer.take();
        self.frame_dump = work.runtime.frame_dump.take();
        self.replay_ns = work.runtime.replay_ns;
        self.asynchronous.in_flight = None;
        self.asynchronous.in_flight_present = false;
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
        if allow_continuation
            && work.continuations_left != 0
            && finished.len() == 1
            && finished[0].gpu_feed_cut
            && !finished[0].parts.canonical
        {
            timing.advance("retain-feed-prefix");
            let done = finished.into_iter().next().ok_or(Error::Argument)?;
            let entry = &work.jobs[0];
            if let Err(error) = self.register_prefix(entry, &done) {
                self.return_loan_jobs(work.jobs);
                self.fault_replay_with(&error);
                return Err(error);
            }
            let epoch = entry.admission.ok_or(Error::Argument)?.epoch;
            self.retain_prefix(entry.queue, entry.job.ticket, epoch, None, done);
            timing.advance("continue-feed-prefix");
            return self.continue_replay_feed(work).map(|next| (true, next));
        }
        let mut pending: VecDeque<_> = work.jobs.into_iter().zip(finished).collect();
        let mut progress = false;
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
            progress |= complete || matches!(done.progress, ReplayProgress::Yielded(_));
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
        Ok((progress, None))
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
        let SubmittedReplayParts {
            token,
            waiter,
            publications,
            faults,
            counters,
            events,
            canonical,
            joined_visibility,
        } = done.parts;
        platform::frame_trace::event(
            "job_native_binding",
            format_args!(
                "queue={queue} ticket={source_ticket} epoch={} token={token:?} canonical={canonical} present={present}",
                epoch.0
            ),
        );
        let retained_bytes = publications
            .iter()
            .map(|write| write.retained_bytes())
            .chain(faults.iter().map(|fault| fault.retained_bytes()))
            .fold(0, u64::saturating_add);
        self.asynchronous.submitted_bytes = self
            .asynchronous
            .submitted_bytes
            .saturating_add(retained_bytes);
        self.asynchronous
            .submitted
            .push_back(super::super::completion::SubmittedReplay {
                epoch,
                source_ticket,
                job,
                present,
                token,
                waiter,
                publications,
                faults,
                counters,
                events,
                presentation: done.presentation,
                retained_bytes,
                canonical,
                cpu_publication: None,
                followup_access: None,
                joined_visibility,
            });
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
            &done.parts.publications,
            &done.parts.counters,
            &done.parts.events,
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
            &done.parts.events,
        );
        Ok(())
    }
}
