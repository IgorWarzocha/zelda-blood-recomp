//! A captured operation lends one typed result slot to its worker and issuer.
use super::super::{Error, RecordingPool, Work, work_queue::WorkQueue};
use super::{IN_METADATA, MetadataScope, SERIAL};
use std::{
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    task::{Context, Poll, Waker},
};

type Job = Box<dyn FnOnce() + Send>;

type Claim = Arc<Mutex<Option<Job>>>;

fn take_claim(claim: &Claim) -> Option<Job> {
    claim.lock().unwrap().take()
}

enum ResultState<T> {
    Waiting(Option<Waker>),
    Completed(Result<T, Error>),
    Taken,
}

struct Slot<T> {
    completed: AtomicBool,
    state: Mutex<ResultState<T>>,
    finished: Condvar,
}

impl<T> Slot<T> {
    fn publish(&self, result: Result<T, Error>) {
        let waiter = {
            let mut state = self.state.lock().unwrap();
            let ResultState::Waiting(waiter) =
                std::mem::replace(&mut *state, ResultState::Completed(result))
            else {
                unreachable!("only the original preparation producer publishes");
            };
            self.completed.store(true, Ordering::Release);
            waiter
        };
        self.finished.notify_one();
        if let Some(waiter) = waiter {
            waiter.wake();
        }
    }
}

// A queued job can be dropped during pool shutdown without entering its body.
// Deliver that cancellation to the original consumer, including blocking drains.
struct Producer<T>(Option<Arc<Slot<T>>>);

impl<T> Producer<T> {
    fn finish(mut self, result: Result<T, Error>) {
        self.0.take().unwrap().publish(result);
    }
}

impl<T> Drop for Producer<T> {
    fn drop(&mut self) {
        if let Some(slot) = self.0.take() {
            slot.publish(Err(Error::Invalid("native metadata preparation cancelled")));
        }
    }
}

/// Work and cancellation both resolve the same ordered consumer's receipt.
#[must_use = "An admitted metadata job must be completed or drained"]
pub struct PreparedMetadata<T> {
    slot: Arc<Slot<T>>,
    inline: Option<Job>,
    claim: Option<Claim>,
    queued: Option<u64>,
    promoted: bool,
    queue: Weak<WorkQueue>,
    serial: usize,
}

impl<T> PreparedMetadata<T> {
    /// Cancel a job still deferred for credit. Queued or entered work is drained.
    pub fn cancel_deferred(mut self) {
        drop(self.inline.take());
    }

    pub fn serial(&self) -> usize {
        self.serial
    }

    pub fn ready(&self) -> bool {
        self.slot.completed.load(Ordering::Acquire)
    }

    /// Give the original head a live producer without waiting for its result.
    /// Returns true when this head starts work that had no queue credit.
    pub fn require(&mut self, pool: &RecordingPool) -> bool {
        if self.ready() {
            return false;
        }
        self.promote();
        let Some(job) = self.inline.take() else {
            return false;
        };
        if let Err(mpsc::SendError(Work::Metadata(job))) = pool
            .send
            .as_ref()
            .expect("live retained recording pool")
            .send_required(Work::Metadata(job))
        {
            // The closed queue returned the unstarted original job.
            job();
        }
        true
    }

    pub fn poll_ready(&mut self, pool: &RecordingPool, cx: &Context<'_>) -> Poll<()> {
        if self.ready() {
            return Poll::Ready(());
        }
        self.require(pool);
        let mut state = self.slot.state.lock().unwrap();
        if let ResultState::Waiting(waiter) = &mut *state {
            if waiter.as_ref().is_none_or(|w| !w.will_wake(cx.waker())) {
                *waiter = Some(cx.waker().clone());
            }
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    }

    fn promote(&mut self) {
        if !std::mem::replace(&mut self.promoted, true)
            && let Some(ticket) = self.queued
            && let Some(queue) = self.queue.upgrade()
        {
            queue.promote(ticket);
        }
    }

    fn complete(&mut self) -> bool {
        let local = self
            .inline
            .take()
            .or_else(|| self.claim.take().and_then(|claim| take_claim(&claim)));
        let ran_here = local.is_some();
        if let Some(job) = local {
            // Taking the shared claim proves the worker has not entered this
            // job. Its exact inbox wrapper has no work left to run or account.
            // If a worker already dequeued that wrapper, it alone releases the
            // queue credit after observing the empty claim.
            if let Some(ticket) = self.queued.take()
                && let Some(queue) = self.queue.upgrade()
            {
                queue.discard_claimed(ticket);
            }
            job();
        } else {
            self.promote();
        }
        if !self.ready() {
            let state = self.slot.state.lock().unwrap();
            drop(
                self.slot
                    .finished
                    .wait_while(state, |state| matches!(state, ResultState::Waiting(_)))
                    .unwrap(),
            );
        }
        ran_here
    }

    pub fn finish(self) -> Result<T, Error> {
        self.finish_claimed().0
    }

    pub(in crate::program) fn finish_claimed(mut self) -> (Result<T, Error>, bool) {
        let ran_here = self.complete();
        let result =
            match std::mem::replace(&mut *self.slot.state.lock().unwrap(), ResultState::Taken) {
                ResultState::Completed(result) => result,
                _ => unreachable!("one original metadata completion"),
            };
        (result, ran_here)
    }

    /// Wait for the worker thread to finish a queued job instead of stealing it
    /// back onto the queue owner thread. Only runs inline if never queued.
    pub(in crate::program) fn finish_waiting(mut self) -> Result<T, Error> {
        if let Some(job) = self.inline.take() {
            job();
        } else if self.queued.is_none() {
            if let Some(job) = self.claim.take().and_then(|claim| take_claim(&claim)) {
                job();
            }
        } else {
            self.promote();
            // Drop our claim handle so WorkQueue::close() drops Producer if shut down.
            self.claim = None;
        }
        if !self.ready() {
            let state = self.slot.state.lock().unwrap();
            drop(
                self.slot
                    .finished
                    .wait_while(state, |state| matches!(state, ResultState::Waiting(_)))
                    .unwrap(),
            );
        }
        match std::mem::replace(&mut *self.slot.state.lock().unwrap(), ResultState::Taken) {
            ResultState::Completed(result) => result,
            _ => unreachable!("one original metadata completion"),
        }
    }
}

impl<T> Drop for PreparedMetadata<T> {
    fn drop(&mut self) {
        // Pending work must not outlive admitted input and accounting owners.
        self.complete();
    }
}

impl RecordingPool {
    /// Start one captured operation immediately. The typed return shape
    /// belongs to its consumer, and submission does not copy it via a channel.
    pub fn prepare_owned<T: Send + 'static>(
        &self,
        role: &'static str,
        count: usize,
        prepare: impl FnOnce() -> T + Send + 'static,
    ) -> PreparedMetadata<T> {
        self.prepare(role, count, false, false, prepare)
    }

    /// Ordered issue can take an unstarted encoding instead of waiting on
    /// unrelated metadata ahead of it on the shared worker queue.
    pub(in crate::program) fn prepare_claimable<T: Send + 'static>(
        &self,
        role: &'static str,
        count: usize,
        required: bool,
        prepare: impl FnOnce() -> T + Send + 'static,
    ) -> PreparedMetadata<T> {
        self.prepare(role, count, true, required, prepare)
    }

    fn prepare<T: Send + 'static>(
        &self,
        role: &'static str,
        count: usize,
        claimable: bool,
        required: bool,
        prepare: impl FnOnce() -> T + Send + 'static,
    ) -> PreparedMetadata<T> {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let credit = if !IN_METADATA.get() {
            self.budget.acquire(0)
        } else {
            None
        };
        let asynchronous = credit.is_some();
        // The transport owns this credit until a worker takes its wrapper or
        // ordered issue removes that exact unstarted entry after claiming it.
        let (queue_credit, credit) = if claimable {
            (credit, None)
        } else {
            (None, credit)
        };
        let slot = Arc::new(Slot {
            completed: AtomicBool::new(false),
            state: Mutex::new(ResultState::Waiting(None)),
            finished: Condvar::new(),
        });
        let producer = Producer(Some(slot.clone()));
        let job = Box::new(move || {
            let _credit = credit;
            let _metadata = MetadataScope::enter();
            let _span = platform::frame_trace::Span::begin(
                "nvn_parallel_preparation_job",
                format_args!("serial={serial} role={role} lane=0 rows={count} consumer_batch=true"),
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(prepare))
                .map_err(|_| Error::Invalid("native metadata preparation worker panicked"));
            let complete = result.is_ok();
            producer.finish(result);
            platform::frame_trace::event(
                "nvn_parallel_preparation_summary",
                format_args!(
                    "serial={serial} role={role} rows={count} consumer_batch=true complete={complete}"
                ),
            );
        }) as Job;
        let queue = self.send.as_ref().expect("live retained recording pool");
        // The single terminal group already occupies an ordered recording slot.
        // It can start without speculative credit and stays claimable by issue
        // if every worker is busy with a different producer.
        let (inline, claim, queued) = if claimable && (asynchronous || required) {
            let claim = Arc::new(Mutex::new(Some(job)));
            let worker = claim.clone();
            let queued = queue
                .enqueue(
                    Work::Metadata(Box::new(move || {
                        let _credit = queue_credit;
                        if let Some(job) = take_claim(&worker) {
                            job();
                        }
                    })),
                    required,
                )
                .ok();
            (None, Some(claim), queued)
        } else if asynchronous {
            match queue.enqueue(Work::Metadata(job), false) {
                Ok(ticket) => (None, None, Some(ticket)),
                Err(mpsc::SendError(Work::Metadata(job))) => (Some(job), None, None),
                Err(_) => unreachable!("only owned metadata was sent"),
            }
        } else {
            (Some(job), None, None)
        };
        platform::frame_trace::event(
            "nvn_parallel_preparation",
            format_args!(
                "serial={serial} role={role} rows={count} lanes=1 consumer_batch=true queued_jobs={} deferred_inline_jobs={} result=slot",
                usize::from(inline.is_none()),
                usize::from(inline.is_some()),
            ),
        );
        PreparedMetadata {
            slot,
            inline,
            claim,
            queued,
            promoted: required,
            queue: Arc::downgrade(queue),
            serial,
        }
    }
}
