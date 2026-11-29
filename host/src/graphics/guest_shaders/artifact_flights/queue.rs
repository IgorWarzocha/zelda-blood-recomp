//! Exact preview requests share the live compiler owner and retain promotion.
//! Discovery never waits for a cold compilation to read the next nomination.
use super::{Flights, Key, Producer, n};
use platform::memory::CompilationPermit;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_PREDICTIONS: usize = 96;

pub(super) struct Job {
    pub request: Arc<n::ExecutableRequest>,
    pub producer: Producer,
    pub prediction: Option<&'static str>,
}

#[derive(Default)]
pub(super) struct Queue {
    required: VecDeque<Job>,
    live: VecDeque<Job>,
    predicted: VecDeque<Job>,
    closed: bool,
}

impl Queue {
    fn front(&mut self) -> &mut VecDeque<Job> {
        if !self.required.is_empty() {
            &mut self.required
        } else if !self.live.is_empty() {
            &mut self.live
        } else {
            &mut self.predicted
        }
    }

    fn needs_permit(&self) -> bool {
        // Live and required shader requests fire immediately across all compiler
        // lanes without permit throttling or 100 ms sleep-poll penalties. Only
        // speculative background predictions remain permit-gated.
        self.required.is_empty() && self.live.is_empty()
    }
}

pub(super) struct Inbox {
    pub queue: Mutex<Queue>,
    pub ready: Condvar,
    pub cancelled: Arc<n::OptimizerCancellation>,
}

#[derive(Clone)]
pub(in super::super) struct Demand(Weak<Inbox>);

impl Demand {
    pub(super) fn new(inbox: &Arc<Inbox>) -> Self {
        Self(Arc::downgrade(inbox))
    }

    pub(in super::super) fn promote(&self, key: Key) {
        let Some(inbox) = self.0.upgrade() else {
            return;
        };
        let mut queue = inbox.queue.lock().unwrap_or_else(|e| e.into_inner());
        let Queue {
            live, predicted, ..
        } = &mut *queue;
        let job = [live, predicted].into_iter().find_map(|jobs| {
            jobs.iter()
                .position(|job| job.request.identity() == key)
                .and_then(|at| jobs.remove(at))
        });
        if let Some(job) = job {
            queue.required.push_back(job);
            drop(queue);
            inbox.ready.notify_all();
        }
    }
}

/// A weak submission capability cannot keep compiler workers alive.
#[derive(Clone)]
pub(in super::super) struct Predictions(Weak<Inbox>);

impl Predictions {
    pub(super) fn new(inbox: &Arc<Inbox>) -> Self {
        Self(Arc::downgrade(inbox))
    }

    /// Admission failure has no flight or error for a later real consumer to
    /// inherit. A joined flight retains its original producer and priority.
    pub(in super::super) fn submit(
        &self,
        request: Arc<n::ExecutableRequest>,
        flights: &Flights,
        origin: &'static str,
    ) -> Option<bool> {
        let inbox = self.0.upgrade()?;
        let mut queue = inbox.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.closed || inbox.cancelled.stopped() || queue.predicted.len() >= MAX_PREDICTIONS {
            return None;
        }
        let (_, producer) = flights.claim_prediction(&request);
        let Some(producer) = producer else {
            return Some(false);
        };
        queue.predicted.push_back(Job {
            request,
            producer,
            prediction: Some(origin),
        });
        drop(queue);
        inbox.ready.notify_all();
        Some(true)
    }
}

impl Inbox {
    pub(super) fn submit(&self, request: Arc<n::ExecutableRequest>, producer: Producer) {
        let job = Job {
            request,
            producer,
            prediction: None,
        };
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.closed || self.cancelled.stopped() {
            drop(queue);
            drop(job);
            return;
        }
        if job
            .producer
            .0
            .as_ref()
            .is_some_and(|flight| flight.required.load(Ordering::Acquire))
        {
            queue.required.push_back(job);
        } else {
            queue.live.push_back(job);
        }
        drop(queue);
        self.ready.notify_all();
    }

    pub(super) fn next(
        &self,
        preview_lane: bool,
    ) -> Option<(Job, Option<CompilationPermit>)> {
        static NOT_CANCELLED: AtomicBool = AtomicBool::new(false);
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if queue.closed || self.cancelled.stopped() {
                return None;
            }
            // Keep one live lane free of optional cold work. Entered compiler
            // calls cannot be preempted just because an ordered consumer arrives.
            if !preview_lane && queue.required.is_empty() && queue.live.is_empty() {
                queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
                continue;
            }
            let needs_permit = queue.needs_permit();
            if let Some(job) = queue.front().front() {
                if !needs_permit {
                    return queue.front().pop_front().map(|job| (job, None));
                }
                // Optional preview work uses physical admission so speculative
                // background jobs never crowd out live memory headroom.
                let estimate = CompilationPermit::cold_initial_estimate(n::cold_source_bytes(
                    job.request.source(),
                ));
                let key = job.request.identity();
                drop(queue);
                let permit = CompilationPermit::try_acquire_isolated(estimate, &NOT_CANCELLED)
                    .ok()
                    .filter(|permit| permit.bytes() >= estimate);
                queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                if queue.closed || self.cancelled.stopped() {
                    drop(queue);
                    return None;
                }
                if queue.needs_permit() != needs_permit
                    || queue
                        .front()
                        .front()
                        .is_none_or(|job| job.request.identity() != key)
                {
                    drop(queue);
                    drop(permit);
                    queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                    continue;
                }
                if let Some(permit) = permit {
                    return queue.front().pop_front().map(|job| (job, Some(permit)));
                }
                queue = self
                    .ready
                    .wait_timeout(queue, std::time::Duration::from_millis(100))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            } else {
                queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    pub(super) fn capacity_changed(&self) {
        self.ready.notify_all();
    }

    pub(super) fn cancel(&self) {
        let queued = {
            let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            if queue.closed {
                return;
            }
            queue.closed = true;
            (
                std::mem::take(&mut queue.required),
                std::mem::take(&mut queue.live),
                std::mem::take(&mut queue.predicted),
            )
        };
        self.ready.notify_all();
        self.cancelled.stop();
        eprintln!(
            "native.artifact_cancel queued={}; active producers retain cleanup",
            queued.0.len() + queued.1.len() + queued.2.len(),
        );
        // Publication may reenter the issuer, so release outside the queue lock.
        drop(queued);
    }
}
