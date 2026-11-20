//! Independent initialization of a private shader-data lease. Encoding may
//! name it early; GPU issue and CPU reads require successful publication.
use crate::{Error, allocation::Span, upload_arena::Mapped};
use std::sync::{
    Arc, Mutex,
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
}

impl Receipt {
    pub fn ready(&self) -> Result<bool, Error> {
        if self.clean.load(Ordering::Acquire) {
            return Ok(true);
        }
        let mut state = self.state.lock().unwrap();
        match &state.result {
            Some(result) => result.clone().map(|()| true),
            None => {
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

type Producer = Box<dyn FnOnce(u64) -> Result<Vec<u8>, Error> + Send>;

pub(crate) fn initialize(
    span: &Span,
    produce: impl FnOnce(u64) -> Result<Vec<u8>, Error>,
) -> Result<(), Error> {
    let bytes = produce(span.buffer.address + span.offset)?;
    Mapped::initialize(span, &bytes)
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
        produce: impl FnOnce(u64) -> Result<Vec<u8>, Error> + Send + 'static,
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
        state.result = Some(result);
        state.waiting
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.credits.fetch_sub(1, Ordering::Release);
    }
}
