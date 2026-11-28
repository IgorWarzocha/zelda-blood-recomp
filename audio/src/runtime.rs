//! Owned audren render thread. The service supplies its real kernel event signal.

mod operands;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audren::{Parameter, RendererPhase};
use crate::mixer::Pace;
use crate::{Error, GuestMemory, Renderer};

struct State {
    renderer: Renderer,
    closing: bool,
    failure: Option<Error>,
    mutation: u64,
    operands: Option<Arc<operands::Operands>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    clients: AtomicUsize,
}

// Register before competing for the state lock. An overloaded mixer must not
// immediately reacquire an unfair mutex ahead of a waiting service call (which
// may hold the guest kernel lock). No audio frame is dropped to make this handoff.
struct Admission<'a>(&'a Shared);
impl<'a> Admission<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.clients.fetch_add(1, Ordering::AcqRel);
        Self(shared)
    }
}
impl Drop for Admission<'_> {
    fn drop(&mut self) {
        // Pair predicate changes with the condition variable's mutex. Without
        // this guard the worker could miss the last client's notification
        // between checking the counter and parking.
        let _state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        self.0.clients.fetch_sub(1, Ordering::AcqRel);
        self.0.wake.notify_all();
    }
}

struct ClientGuard<'a> {
    // Fields drop in order: unlock before admission's synchronized handoff.
    state: MutexGuard<'a, State>,
    _admission: Admission<'a>,
}
impl std::ops::Deref for ClientGuard<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.state
    }
}
impl std::ops::DerefMut for ClientGuard<'_> {
    fn deref_mut(&mut self) -> &mut State {
        self.state.mutation = self.state.mutation.wrapping_add(1);
        self.state.operands = None;
        &mut self.state
    }
}

/// Dropping the service stops and joins the worker before closing its playback stream.
pub struct Runtime {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Runtime {
    /// `signal` must never wait for the kernel lock: session teardown can hold
    /// it while joining this worker. The host notifier tries the lock and defers
    /// delivery to its owner's unlock handoff when it is busy.
    pub fn open(
        parameter: Parameter,
        memory: GuestMemory,
        signal: impl Fn() + Send + 'static,
    ) -> Result<Self, Error> {
        let mut renderer = Renderer::from_parameter(parameter);
        renderer.start_service()?;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                renderer,
                closing: false,
                failure: None,
                mutation: 0,
                operands: None,
            }),
            wake: Condvar::new(),
            clients: AtomicUsize::new(0),
        });
        let worker = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("audren".into())
            .spawn(move || run(worker, memory, signal))
            .map_err(|_| Error::Rejected("cannot start audren worker"))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn request_update(
        &self,
        input: &[u8],
        output: &mut [u8],
        performance_size: usize,
    ) -> Result<(), Error> {
        let mut state = self.lock()?;
        state
            .renderer
            .request_update(input, output, performance_size)?;
        Ok(())
    }

    pub fn start(&self) -> Result<(), Error> {
        self.lock()?.renderer.start()?;
        self.shared.wake.notify_all();
        Ok(())
    }

    pub fn stop(&self) -> Result<(), Error> {
        self.lock()?.renderer.stop()
    }

    pub fn phase(&self) -> Result<RendererPhase, Error> {
        Ok(self.lock()?.renderer.phase())
    }

    pub fn time_limit(&self) -> Result<u32, Error> {
        Ok(self.lock()?.renderer.time_limit())
    }

    pub fn set_time_limit(&self, limit: u32) -> Result<(), Error> {
        self.lock()?.renderer.set_time_limit(limit);
        Ok(())
    }

    pub fn voice_drop(&self) -> Result<f32, Error> {
        Ok(self.lock()?.renderer.voice_drop())
    }

    pub fn set_voice_drop(&self, value: f32) -> Result<(), Error> {
        self.lock()?.renderer.set_voice_drop(value);
        Ok(())
    }

    pub fn set_volume(&self, value: f32) -> Result<(), Error> {
        self.lock()?.renderer.mixer.set_volume(value);
        Ok(())
    }

    fn lock(&self) -> Result<ClientGuard<'_>, Error> {
        let admission = Admission::new(&self.shared);
        let state = self
            .shared
            .state
            .lock()
            .map_err(|_| Error::Rejected("audren worker lock poisoned"))?;
        if let Some(error) = state.failure {
            return Err(error);
        }
        if state.closing {
            return Err(Error::Rejected("audren worker closed"));
        }
        Ok(ClientGuard {
            state,
            _admission: admission,
        })
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        {
            let _admission = Admission::new(&self.shared);
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.closing = true;
            self.shared.wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(shared: Arc<Shared>, mut memory: GuestMemory, signal: impl Fn()) {
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    let frame = Duration::from_nanos(
        state.renderer.sample_count() as u64 * 1_000_000_000 / state.renderer.sample_rate() as u64,
    );
    let mut next = Instant::now();
    'ticks: while !state.closing {
        if shared.clients.load(Ordering::Acquire) != 0 {
            state = shared
                .wake
                .wait_while(state, |_| shared.clients.load(Ordering::Acquire) != 0)
                .unwrap_or_else(|e| e.into_inner());
            if state.closing {
                break;
            }
        }
        let now = Instant::now();
        let pace = state.renderer.mixer.pace(crate::monotonic_ns());
        let wait = match pace {
            Ok(Pace::Now) => {
                next = now + frame;
                Duration::ZERO
            }
            Ok(Pace::WaitNs(ns)) => Duration::from_nanos(ns),
            Ok(Pace::Timer | Pace::Even(_)) => next.saturating_duration_since(now),
            Err(error) => {
                state.failure = Some(error);
                break;
            }
        };
        if !wait.is_zero() {
            state = shared
                .wake
                .wait_timeout(state, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            // The queue was well above the target, so this wait rendered nothing.
            // The next frame is due from the end of the wait.
            if matches!(pace, Ok(Pace::WaitNs(_))) {
                next = Instant::now();
            }
            continue;
        }
        match pace {
            Ok(Pace::Timer) => {
                if now.saturating_duration_since(next) > Duration::from_millis(100) {
                    next = now;
                }
                next += frame;
            }
            Ok(Pace::Even(scale)) => {
                if now.saturating_duration_since(next) > Duration::from_millis(100) {
                    next = now;
                }
                let frame_ns = frame.as_nanos() as u64;
                let scaled = (frame_ns as f64 * (f64::from(scale) / 1_000.0)) as u64;
                next += Duration::from_nanos(scaled);
            }
            _ => {}
        }
        while memory.observes_cpu() && state.renderer.phase() == RendererPhase::Started {
            if state.operands.is_none() {
                state.operands = Some(Arc::new(operands::Operands::of(&state.renderer)));
            }
            let operands = state.operands.as_ref().unwrap().clone();
            let mutation = state.mutation;
            drop(state);
            let visible = memory
                .admit(&operands.reads, false)
                .and_then(|()| memory.admit(&operands.writes, true));
            state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(error) = visible {
                state.failure = Some(error);
                drop(state);
                signal();
                return;
            }
            if shared.clients.load(Ordering::Acquire) != 0 {
                state = shared
                    .wake
                    .wait_while(state, |_| shared.clients.load(Ordering::Acquire) != 0)
                    .unwrap_or_else(|e| e.into_inner());
            }
            if state.closing {
                break 'ticks;
            }
            if state.mutation == mutation {
                break;
            }
            // A service changed the producer recipe while publication waited.
            // Re-admit that recipe before executing the original mix exactly once.
        }
        if let Err(error) = state.renderer.mix(&mut memory) {
            state.failure = Some(error);
            drop(state);
            // Wake the guest so its next service call observes the actual failure.
            signal();
            return;
        }
        drop(state);
        signal();
        state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    }
}
