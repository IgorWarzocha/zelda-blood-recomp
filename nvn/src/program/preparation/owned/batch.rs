//! One admitted consumer's owned metadata completion on the existing pool.
use super::super::{Error, RecordingPool, Work};
use super::{Active, Credit, IN_METADATA, SERIAL};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
    mpsc,
};
use std::task::{Context, Poll, Waker};

type Job = Box<dyn FnOnce() + Send>;
enum State<U> {
    Pending {
        serial: usize,
        receive: mpsc::Receiver<Result<Vec<U>, Error>>,
        inline: Option<Job>,
        wake: Arc<Mutex<Option<Waker>>>,
    },
    Ready(Result<Vec<U>, Error>),
    Taken,
}

/// The original result of one captured batch. Polling never executes work.
/// Consume or drop the receipt before releasing the caller's admission owners.
#[must_use = "An admitted metadata batch must be completed or drained"]
pub struct PreparedBatch<U> {
    state: State<U>,
}

impl<U> PreparedBatch<U> {
    /// Same original job identity used by the producer's preparation span.
    pub fn pending_serial(&self) -> Option<usize> {
        match &self.state {
            State::Pending { serial, .. } => Some(*serial),
            _ => None,
        }
    }

    pub fn ready(&mut self) -> bool {
        let State::Pending {
            receive, inline, ..
        } = &mut self.state
        else {
            return true;
        };
        if inline.is_some() {
            return false;
        }
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(Error::Invalid("native metadata preparation cancelled"))
            }
        };
        self.state = State::Ready(result);
        true
    }

    /// Start an owned fallback only at the consuming queue head. This adds
    /// at most one excess queued job per suspended realization, never a
    /// window of work outside the ordinary shared recording credits.
    pub fn poll_ready(&mut self, pool: &RecordingPool, cx: &Context<'_>) -> Poll<()> {
        if self.ready() {
            return Poll::Ready(());
        }
        let State::Pending { inline, wake, .. } = &mut self.state else {
            unreachable!("unready batch has a completion owner");
        };
        let wake = wake.clone();
        let mut waiter = wake.lock().unwrap();
        if let Some(job) = inline.take() {
            if let Err(mpsc::SendError(Work::Metadata(job))) = pool
                .send
                .as_ref()
                .expect("live retained recording pool")
                .send(Work::Metadata(job))
            {
                *inline = Some(job);
                drop(waiter);
                self.complete();
                return Poll::Ready(());
            }
        }
        // Publication sends the result before taking this lock, so either
        // this second check observes it or the producer observes the waker.
        if self.ready() {
            Poll::Ready(())
        } else {
            *waiter = Some(cx.waker().clone());
            Poll::Pending
        }
    }

    fn complete(&mut self) {
        let State::Pending {
            receive, inline, ..
        } = &mut self.state
        else {
            return;
        };
        if let Some(job) = inline.take() {
            job();
        }
        let result = receive
            .recv()
            .map_err(|_| Error::Invalid("native metadata preparation cancelled"))
            .and_then(|result| result);
        self.state = State::Ready(result);
    }

    pub fn finish(mut self) -> Result<Vec<U>, Error> {
        self.complete();
        match std::mem::replace(&mut self.state, State::Taken) {
            State::Ready(result) => result,
            _ => unreachable!("one original metadata completion"),
        }
    }
}

impl<U> Drop for PreparedBatch<U> {
    fn drop(&mut self) {
        // Cancellation cannot detach admitted native work or free its inputs
        // underneath an executing worker. Structured callers additionally
        // publish their material accounting on the original ordered actor.
        self.complete();
    }
}

impl RecordingPool {
    /// Queue one captured consumer immediately. The existing global work credits
    /// bound admission. Nested work and exhausted credits stay owned but inline;
    /// neither path executes that fallback before returning the receipt.
    pub fn prepare_owned<T, U, F>(
        &self,
        role: &'static str,
        items: Vec<T>,
        prepare: F,
    ) -> Result<PreparedBatch<U>, Error>
    where
        T: Send + 'static,
        U: Send + 'static,
        F: Fn(T) -> U + Send + Sync + 'static,
    {
        let count = items.len();
        if count == 0 {
            return Ok(PreparedBatch {
                state: State::Ready(Ok(Vec::new())),
            });
        }
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let credit = (!IN_METADATA.get())
            .then(|| {
                self.credits
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                        (count < super::super::MAX_WORK_JOBS).then_some(count + 1)
                    })
                    .ok()
                    .map(|_| Credit(self.credits.clone()))
            })
            .flatten();
        let asynchronous = credit.is_some();
        let (send, receive) = mpsc::sync_channel(1);
        let wake = Arc::<Mutex<Option<Waker>>>::default();
        let completion = wake.clone();
        let job = Box::new(move || {
            let _credit = credit;
            let active = AtomicUsize::new(1);
            let _active = Active {
                count: &active,
                previous: IN_METADATA.replace(true),
            };
            let _span = platform::frame_trace::Span::begin(
                "nvn_parallel_preparation_job",
                format_args!("serial={serial} role={role} lane=0 rows={count} consumer_batch=true"),
            );
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                items.into_iter().map(prepare).collect::<Vec<_>>()
            }))
            .map_err(|_| Error::Invalid("native metadata preparation worker panicked"));
            let complete = result.is_ok();
            let _ = send.send(result);
            let waiter = completion.lock().unwrap().take();
            if let Some(waiter) = waiter {
                waiter.wake();
            }
            platform::frame_trace::event(
                "nvn_parallel_preparation_summary",
                format_args!(
                    "serial={serial} role={role} rows={count} consumer_batch=true complete={complete}"
                ),
            );
        }) as Job;
        let inline = if asynchronous {
            match self
                .send
                .as_ref()
                .expect("live retained recording pool")
                .send(Work::Metadata(job))
            {
                Ok(()) => None,
                Err(mpsc::SendError(Work::Metadata(job))) => Some(job),
                Err(_) => unreachable!("only owned metadata was sent"),
            }
        } else {
            Some(job)
        };
        platform::frame_trace::event(
            "nvn_parallel_preparation",
            format_args!(
                "serial={serial} role={role} rows={count} lanes=1 consumer_batch=true queued_jobs={} deferred_inline_jobs={}",
                usize::from(inline.is_none()),
                usize::from(inline.is_some())
            ),
        );
        Ok(PreparedBatch {
            state: State::Pending {
                serial,
                receive,
                inline,
                wake,
            },
        })
    }
}
