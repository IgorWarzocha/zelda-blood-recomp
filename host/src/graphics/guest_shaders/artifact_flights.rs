//! One compiler flight per canonical executable, independent of live layouts.
use super::*;
use std::{
    sync::{Condvar, Mutex, OnceLock, Weak, mpsc},
    task::{Context, Poll, Waker},
    thread::JoinHandle,
};

type Key = [u8; 32];
#[derive(Clone)]
pub(super) struct Compiled {
    pub artifact: Arc<n::Artifact>,
    pub receipt: n::ArtifactUse,
    pub rate: nvn::graphics::rate_palette::Selector,
}

impl Compiled {
    pub fn new(receipt: n::ArtifactUse, artifact: Arc<n::Artifact>) -> Self {
        let rate = super::rate_selector(&artifact);
        Self {
            artifact,
            receipt,
            rate,
        }
    }
}
type Result = std::result::Result<Compiled, BootFault>;

#[derive(Default)]
pub(super) struct Flights(Mutex<HashMap<Key, Weak<Flight>>>);

impl Flights {
    pub fn claim(
        &self,
        request: &n::ExecutableRequest,
        required: bool,
    ) -> (Arc<Flight>, Option<Producer>) {
        let mut flights = self.0.lock().unwrap();
        let key = request.identity();
        if let Some(flight) = flights.get(&key).and_then(Weak::upgrade)
            && flight.admit(required)
        {
            return (flight, None);
        }
        // Only live demand or an admitted worker holds a strong flight. This
        // index cannot retain compiler products or cancelled request inputs.
        if flights.len() >= 128 {
            flights.retain(|_, flight| flight.strong_count() != 0);
        }
        let flight = Arc::new(Flight::default());
        assert!(flight.admit(required));
        flights.insert(key, Arc::downgrade(&flight));
        (flight.clone(), Some(Producer(Some(flight))))
    }
}

#[derive(Default)]
pub(super) struct Flight {
    result: OnceLock<Result>,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    waiters: Vec<Waker>,
    required: bool,
    declined: bool,
}

impl Flight {
    fn admit(&self, required: bool) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.declined {
            return false;
        }
        state.required |= required;
        true
    }

    pub fn get(&self) -> Option<&Result> {
        self.result.get()
    }

    pub fn poll(&self, cx: &mut Context<'_>) -> Poll<()> {
        if self.get().is_some() {
            return Poll::Ready(());
        }
        let mut state = self.state.lock().unwrap();
        if self.get().is_some() {
            return Poll::Ready(());
        }
        if !state.waiters.iter().any(|old| old.will_wake(cx.waker())) {
            state.waiters.push(cx.waker().clone());
        }
        Poll::Pending
    }

    pub fn wait(&self) -> Result {
        if let Some(result) = self.get() {
            return result.clone();
        }
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(result) = self.get() {
                return result.clone();
            }
            state = self.changed.wait(state).unwrap();
        }
    }

    fn publish(&self, result: Result) {
        let mut state = self.state.lock().unwrap();
        assert!(self.result.set(result).is_ok(), "one compiler producer");
        let wake = std::mem::take(&mut state.waiters);
        drop(state);
        self.changed.notify_all();
        for waiter in wake {
            waiter.wake();
        }
    }
}

pub(super) struct Producer(Option<Arc<Flight>>);
impl Producer {
    pub fn publish(mut self, result: Result) {
        self.0.take().unwrap().publish(result);
    }

    /// Losing optional CPU/memory admission isn't a compiler failure. A
    /// live borrower acquired before this cut escalates the original flight;
    /// after the cut it starts a fresh required flight, not a negative hit.
    pub fn decline(self, error: BootFault) -> std::result::Result<(), Self> {
        {
            let mut state = self.0.as_ref().unwrap().state.lock().unwrap();
            if state.required {
                drop(state);
                return Err(self);
            }
            state.declined = true;
        }
        self.publish(Err(error));
        Ok(())
    }
}
impl Drop for Producer {
    fn drop(&mut self) {
        if let Some(flight) = self.0.take() {
            flight.publish(Err(fault("native shader compilation cancelled")));
        }
    }
}

type Job = (Arc<n::ExecutableRequest>, Producer);

/// Live work is admitted by bounded ordered consumers, never by speculative
/// inventory. A fixed compiler cohort also bounds external optimizer children.
pub(super) struct Workers {
    send: Option<mpsc::Sender<Job>>,
    lanes: Vec<JoinHandle<()>>,
}

impl Workers {
    pub fn start(compiler: &n::Compiler) -> std::result::Result<Self, BootFault> {
        let (send, receive) = mpsc::channel::<Job>();
        let receive = Arc::new(Mutex::new(receive));
        let mut workers = Self {
            send: Some(send),
            lanes: Vec::new(),
        };
        for index in 0..2 {
            let receive = receive.clone();
            let mut compiler = compiler.fork_worker();
            workers.lanes.push(
                std::thread::Builder::new()
                    .name(format!("native-stage-live-{index}"))
                    .spawn(move || {
                        loop {
                            let job = receive.lock().unwrap().recv();
                            let Ok((request, producer)) = job else {
                                return;
                            };
                            producer.publish(compile(&mut compiler, &request));
                        }
                    })
                    .map_err(fault)?,
            );
        }
        Ok(workers)
    }

    pub fn submit(&self, request: Arc<n::ExecutableRequest>, producer: Producer) {
        // If a lane has failed, dropping SendError publishes cancellation for
        // this exact receipt rather than leaving a waiter behind.
        let _ = self.send.as_ref().unwrap().send((request, producer));
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        drop(self.send.take());
        for worker in self.lanes.drain(..) {
            if worker.join().is_err() {
                eprintln!("required native shader compilation lane panicked");
            }
        }
    }
}

pub(super) fn compile(compiler: &mut n::Compiler, request: &n::ExecutableRequest) -> Result {
    compiler
        .compile_executable(request)
        .map(|(receipt, artifact)| Compiled::new(receipt, artifact))
        .map_err(|error| {
            fault(format!(
                "native Ampere source={:02x?}: {error}",
                request.source().identity()
            ))
        })
}
