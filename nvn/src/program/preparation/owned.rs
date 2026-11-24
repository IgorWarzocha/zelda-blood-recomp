//! Execute already captured independent metadata on the existing native workers.
//! Results retain input order; this boundary grants no guest-memory authority.
use super::{Error, MAX_WORK_JOBS, RecordingPool, Work};
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
};

mod receipt;
pub use receipt::PreparedMetadata;
static SERIAL: AtomicUsize = AtomicUsize::new(1);

thread_local! {
    // A metadata job can call a helper that uses the same pool. Do that inner
    // work inline, so workers can never wait for jobs queued behind themselves.
    static IN_METADATA: Cell<bool> = const { Cell::new(false) };
}

struct MetadataScope(bool);

impl MetadataScope {
    fn enter() -> Self {
        Self(IN_METADATA.replace(true))
    }
}

impl Drop for MetadataScope {
    fn drop(&mut self) {
        IN_METADATA.set(self.0);
    }
}

struct Active<'a>(&'a AtomicUsize);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

pub(super) struct Credit(Arc<AtomicUsize>);

impl Credit {
    pub(super) fn acquire(credits: &Arc<AtomicUsize>) -> Option<Self> {
        credits
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_WORK_JOBS).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(credits.clone()))
    }
}

impl Drop for Credit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

#[derive(Default)]
struct Running {
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl RecordingPool {
    /// Transform owned, independent native metadata. The caller participates;
    /// accepted worker jobs share the existing upload-work admission bound.
    /// Input order is also result order, including a consumer's first failure.
    pub fn map_owned<T, U, F>(
        &self,
        role: &'static str,
        items: Vec<T>,
        minimum_batch: usize,
        prepare: F,
    ) -> Result<Vec<U>, Error>
    where
        T: Send + 'static,
        U: Send + 'static,
        F: Fn(T) -> U + Send + Sync + 'static,
    {
        if minimum_batch == 0 {
            return Err(Error::Invalid("native metadata batch must be nonempty"));
        }
        let count = items.len();
        if count == 0 {
            return Ok(Vec::new());
        }
        let lanes = if IN_METADATA.get() {
            1
        } else {
            count
                .div_ceil(minimum_batch)
                .min(self.workers.len().max(1))
                .max(1)
        };
        let width = count.div_ceil(lanes);
        let prepare = Arc::new(prepare);
        let running = Arc::new(Running::default());
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let _span = platform::frame_trace::Span::begin(
            "nvn_parallel_preparation",
            format_args!("serial={serial} role={role} rows={count} lanes={lanes}"),
        );
        let mut input = items.into_iter();
        let mut receivers = Vec::with_capacity(lanes);
        let mut queued = 0;
        let mut inline = 0;
        for lane in 0..lanes {
            let rows: Vec<_> = input.by_ref().take(width).collect();
            if rows.is_empty() {
                break;
            }
            let credit = (lane + 1 < lanes)
                .then(|| {
                    self.credits
                        .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                            (count < MAX_WORK_JOBS).then_some(count + 1)
                        })
                        .ok()
                        .map(|_| Credit(self.credits.clone()))
                })
                .flatten();
            let asynchronous = credit.is_some();
            let prepare = prepare.clone();
            let running = running.clone();
            let (send, receive) = mpsc::sync_channel(1);
            let job = Box::new(move || {
                let _credit = credit;
                let active = running.active.fetch_add(1, Ordering::AcqRel) + 1;
                running.peak.fetch_max(active, Ordering::Relaxed);
                let _active = Active(&running.active);
                let _metadata = MetadataScope::enter();
                let _span = platform::frame_trace::Span::begin(
                    "nvn_parallel_preparation_job",
                    format_args!(
                        "serial={serial} role={role} lane={lane} rows={} asynchronous={asynchronous}",
                        rows.len()
                    ),
                );
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    rows.into_iter().map(|row| prepare(row)).collect::<Vec<_>>()
                }))
                .map_err(|_| Error::Invalid("native metadata preparation worker panicked"));
                let _ = send.send(result);
            }) as Box<dyn FnOnce() + Send>;
            receivers.push(receive);
            if asynchronous {
                match self
                    .send
                    .as_ref()
                    .expect("live retained recording pool")
                    .send_required(Work::Metadata(job))
                {
                    Ok(()) => queued += 1,
                    Err(mpsc::SendError(Work::Metadata(job))) => {
                        // Ownership came back from the failed send. This work
                        // has never executed and can complete on its caller.
                        inline += 1;
                        job();
                    }
                    Err(_) => unreachable!("only owned metadata was sent"),
                }
            } else {
                inline += 1;
                job();
            }
        }
        let mut result = Vec::with_capacity(count);
        let mut failure = None;
        for receive in receivers {
            match receive
                .recv()
                .map_err(|_| Error::Invalid("native metadata preparation cancelled"))
                .and_then(|result| result)
            {
                Ok(rows) => result.extend(rows),
                Err(error) if failure.is_none() => failure = Some(error),
                Err(_) => {}
            }
        }
        platform::frame_trace::event(
            "nvn_parallel_preparation_summary",
            format_args!(
                "serial={serial} role={role} rows={count} queued_jobs={queued} inline_jobs={inline} peak_jobs={} complete={}",
                running.peak.load(Ordering::Acquire),
                failure.is_none(),
            ),
        );
        failure.map_or(Ok(result), Err)
    }
}
