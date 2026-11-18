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
            .queue_present_prerequisites
            .get(&queue)
            .into_iter()
            .flatten()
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
            self.queue_present_prerequisites
                .insert(queue, presents.clone());
            self.present_prerequisites.insert(ticket, presents);
        } else {
            self.queue_present_prerequisites.remove(&queue);
        }
    }

    pub(super) fn replay_heads(&self) -> Vec<Head> {
        let mut heads: Vec<_> = self
            .queues
            .iter()
            .filter_map(|(&queue, jobs)| {
                jobs.front().map(|job| Head {
                    ticket: job.ticket,
                    queue,
                    deferred: false,
                })
            })
            .collect();
        if let Some((queue, job)) = self.deferred_presents.front() {
            heads.push(Head {
                ticket: job.ticket,
                queue: *queue,
                deferred: true,
            });
        }
        heads.sort_unstable_by_key(|head| head.ticket);
        heads
    }

    pub(super) fn replay_head(&self, head: Head) -> Result<&Job, Error> {
        let job = if head.deferred {
            self.deferred_presents.front().map(|(_, job)| job)
        } else {
            self.queues.get(&head.queue).and_then(|jobs| jobs.front())
        };
        job.filter(|job| job.ticket == head.ticket)
            .ok_or(Error::Argument)
    }

    pub(super) fn take_replay_head(&mut self, head: Head) -> Result<Job, Error> {
        self.replay_head(head)?;
        if head.deferred {
            self.deferred_presents.pop_front().map(|(_, job)| job)
        } else {
            self.queues
                .get_mut(&head.queue)
                .and_then(|jobs| jobs.pop_front())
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
            self.queues.entry(queue).or_default().push_front(job);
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
                    .filter(|prefix| prefix.present)
                    .count()
                + usize::from(self.asynchronous.completion_present)
                >= vk::MAX_PRESENTS_IN_FLIGHT
        {
            return Ok(false);
        }
        self.renderer
            .as_ref()
            .ok_or_else(|| Error::Unsupported("GPU replay is not initialized".into()))?
            .submission_ready(self, head.queue)
    }
}
