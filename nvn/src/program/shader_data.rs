//! Independent initialization of a private shader-data lease. Encoding may
//! name it early; GPU issue and CPU reads require successful publication.
use super::preparation::work_queue::WorkQueue;
use crate::{Error, allocation::Span, upload_arena::Mapped};
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Default)]
pub(crate) struct Receipt {
    state: Mutex<State>,
    clean: AtomicBool,
}

#[derive(Default)]
struct State {
    result: Option<Result<(), Error>>,
    waiting: bool,
    first_wait_ns: Option<u64>,
    queued: Option<(Weak<WorkQueue>, u64)>,
}

impl Receipt {
    pub(super) fn queued(&self, queue: &Arc<WorkQueue>, ticket: u64) {
        let mut state = self.state.lock().unwrap();
        if state.result.is_none() {
            state.queued = Some((Arc::downgrade(queue), ticket));
        }
    }

    pub fn ready(&self) -> Result<bool, Error> {
        if self.clean.load(Ordering::Acquire) {
            return Ok(true);
        }
        let mut state = self.state.lock().unwrap();
        match &state.result {
            Some(result) => result.clone().map(|()| true),
            None => {
                if let Some((queue, ticket)) = state.queued.take()
                    && let Some(queue) = queue.upgrade()
                {
                    queue.promote(ticket);
                }
                if !state.waiting && platform::frame_trace::event_enabled("nvn_stage_data_ready") {
                    state.first_wait_ns = Some(platform::frame_trace::now_ns());
                }
                state.waiting = true;
                Ok(false)
            }
        }
    }
}

pub(crate) fn ready(inputs: &[Arc<Receipt>]) -> Result<bool, Error> {
    for input in inputs {
        if !input.ready()? {
            return Ok(false);
        }
    }
    Ok(true)
}

type Producer = Box<dyn FnOnce(u64, &mut [u8]) -> Result<(), Error> + Send>;

pub(crate) fn initialize(
    span: &Span,
    produce: impl FnOnce(u64, &mut [u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    Mapped::initialize_zeroed(span, produce)
}

pub(super) struct Job {
    span: Span,
    produce: Option<Producer>,
    receipt: Arc<Receipt>,
    credits: Arc<AtomicUsize>,
}

impl Job {
    pub fn new(
        span: Span,
        produce: impl FnOnce(u64, &mut [u8]) -> Result<(), Error> + Send + 'static,
        credits: Arc<AtomicUsize>,
    ) -> (Self, Arc<Receipt>) {
        let receipt = Arc::<Receipt>::default();
        (
            Self {
                span,
                produce: Some(Box::new(produce)),
                receipt: receipt.clone(),
                credits,
            },
            receipt,
        )
    }

    pub fn run(mut self) -> bool {
        if Arc::strong_count(&self.receipt) == 1 {
            return false;
        }
        let _trace = platform::frame_trace::Span::begin(
            "nvn_stage_root_worker",
            format_args!("bytes={}", self.span.len),
        );
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            initialize(&self.span, self.produce.take().unwrap())
        }))
        .unwrap_or(Err(Error::Invalid("native shader data worker panicked")));
        let mut state = self.receipt.state.lock().unwrap();
        if let Some(begin) = state.first_wait_ns {
            platform::frame_trace::event(
                "nvn_stage_data_ready",
                format_args!(
                    "input={} waiting_since_ns={begin} ok={}",
                    Arc::as_ptr(&self.receipt) as usize,
                    result.is_ok()
                ),
            );
        }
        if result.is_ok() {
            self.receipt.clean.store(true, Ordering::Release);
        }
        state.queued = None;
        state.result = Some(result);
        state.waiting
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if self.produce.is_some() {
            let mut state = self.receipt.state.lock().unwrap();
            state.queued = None;
            state.result = Some(Err(Error::Invalid("native shader data cancelled")));
        }
        self.credits.fetch_sub(1, Ordering::Release);
    }
}
