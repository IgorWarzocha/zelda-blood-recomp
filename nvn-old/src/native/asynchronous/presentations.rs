//! A copied present source releases its logical queue without releasing its
//! ticket. WSI consumes retained sources in FIFO order after their fault proof.
use super::*;

#[derive(Clone, Copy)]
pub(super) struct Head {
    pub(super) ticket: u64,
    pub queue: u64,
    deferred: bool,
}

impl Scheduler {
    fn raw_ticket_done(&self, ticket: u64) -> bool {
        ticket <= self.frontier || self.done.contains(&ticket)
    }

    pub(super) fn present_ordered_ticket_done(&self, ticket: u64) -> bool {
        // Entries name original present tickets, including a present itself.
        // Raw completion avoids recursive ancestry and never invents WSI proof.
        self.raw_ticket_done(ticket)
            && self
                .present_prerequisites
                .get(&ticket)
                .is_none_or(|presents| {
                    presents
                        .iter()
                        .all(|&present| self.raw_ticket_done(present))
                })
    }

    pub(super) fn note_present_prerequisites(&mut self, queue: u64, ticket: u64, kind: &Kind) {
        while self
            .present_prerequisites
            .first_key_value()
            .is_some_and(|(&t, _)| t <= self.frontier)
        {
            self.present_prerequisites.pop_first();
        }
        let mut presents: Vec<_> = self
            .queues
            .get(&queue)
            .into_iter()
            .flat_map(|q| &q.presents)
            .copied()
            .filter(|&p| !self.raw_ticket_done(p))
            .collect();
        match kind {
            Kind::Present(_) => {
                presents.push(ticket);
            }
            Kind::Commands { waits, .. } => {
                for wait in waits {
                    if let Some(required) = self.present_prerequisites.get(wait) {
                        presents.extend(
                            required
                                .iter()
                                .copied()
                                .filter(|&p| !self.raw_ticket_done(p)),
                        );
                    }
                }
            }
        }
        presents.sort_unstable();
        presents.dedup();
        if !presents.is_empty() {
            self.present_prerequisites.insert(ticket, presents.clone());
        }
        self.queues.entry(queue).or_default().presents = presents;
    }

    /// The live queue heads are indexed at mutation. A returned job is not a
    /// readiness proof; the selector still admits its current dependencies.
    pub(super) fn next_head(&self, after: u64) -> Option<Head> {
        let next = self
            .heads
            .range((std::ops::Bound::Excluded(after), std::ops::Bound::Unbounded))
            .next()
            .map(|(&ticket, &queue)| Head {
                ticket,
                queue,
                deferred: false,
            });
        if let Some((queue, job)) = self.deferred_presents.front()
            && job.ticket > after
            && next.is_none_or(|h| job.ticket < h.ticket)
        {
            return Some(Head {
                ticket: job.ticket,
                queue: *queue,
                deferred: true,
            });
        }
        next
    }

    pub(super) fn enqueue(&mut self, queue: u64, job: Job) {
        let jobs = &mut self.queues.entry(queue).or_default().jobs;
        if jobs.is_empty() {
            self.heads.insert(job.ticket, queue);
        }
        jobs.push_back(job);
    }

    pub(super) fn replay_head(&self, head: Head) -> Result<&Job, Error> {
        let job = if head.deferred {
            self.deferred_presents.front().map(|(_, job)| job)
        } else {
            self.queues.get(&head.queue).and_then(|q| q.jobs.front())
        };
        job.filter(|job| job.ticket == head.ticket)
            .ok_or(Error::Argument)
    }

    pub(super) fn take_replay_head(&mut self, head: Head) -> Result<Job, Error> {
        self.replay_head(head)?;
        if head.deferred {
            self.deferred_presents.pop_front().map(|(_, job)| job)
        } else {
            let jobs = &mut self
                .queues
                .get_mut(&head.queue)
                .ok_or(Error::Argument)?
                .jobs;
            self.heads.remove(&head.ticket);
            let job = jobs.pop_front();
            if let Some(next) = jobs.front() {
                self.heads.insert(next.ticket, head.queue);
            }
            job
        }
        .ok_or(Error::Argument)
    }

    pub(super) fn return_replay_job(&mut self, queue: u64, job: Job) {
        if matches!(&job.kind, Kind::Present(present) if present.retained.is_some()) {
            let index = self
                .deferred_presents
                .partition_point(|(_, pending)| pending.ticket < job.ticket);
            self.deferred_presents.insert(index, (queue, job));
        } else {
            let jobs = &mut self.queues.entry(queue).or_default().jobs;
            if let Some(old) = jobs.front() {
                self.heads.remove(&old.ticket);
            }
            self.heads.insert(job.ticket, queue);
            jobs.push_front(job);
        }
    }
}

impl Runtime {
    pub(super) fn replay_head_ready(&self, head: Head) -> Result<bool, Error> {
        let job = self.asynchronous.replay_head(head)?;
        if !self.job_ready(job)? {
            return Ok(false);
        }
        if head.deferred {
            // This private image has no dependency on a later command cursor
            // parked on the original queue or on the guest texture's new use.
            return Ok(true);
        }
        if matches!(job.kind, Kind::Present(_))
            && self.asynchronous.deferred_presents.len()
                + self
                    .asynchronous
                    .submitted
                    .iter()
                    .filter(|prefix| prefix.is_present())
                    .count()
                + usize::from(self.asynchronous.completion_present)
                >= vk::MAX_PRESENTS_IN_FLIGHT
        {
            return Ok(false);
        }
        self.renderer
            .as_ref()
            .ok_or_else(|| Error::Unsupported("GPU replay is not initialized".into()))?
            .submission_ready(
                self,
                head.queue,
                match &job.kind {
                    Kind::Commands { invocation, .. } => Some(invocation),
                    Kind::Present(_) => None,
                },
                self.asynchronous
                    .queues
                    .get(&head.queue)
                    .and_then(|q| q.registers.as_ref())
                    .and_then(|r| r.release_epoch),
            )
    }
}
