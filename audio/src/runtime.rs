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
    updates: u64,
    last_update: Option<Instant>,
    update_max: Duration,
    mutation: u64,
    operands: Option<Arc<operands::Operands>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    clients: AtomicUsize,
    diagnostics: bool,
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
                updates: 0,
                last_update: None,
                update_max: Duration::ZERO,
                mutation: 0,
                operands: None,
            }),
            wake: Condvar::new(),
            clients: AtomicUsize::new(0),
            diagnostics: crate::diagnostics::enabled(),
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
        let started = self.shared.diagnostics.then(Instant::now);
        let mut state = self.lock()?;
        state
            .renderer
            .request_update(input, output, performance_size)?;
        if let Some(started) = started {
            let now = Instant::now();
            let stats = &mut *state;
            stats.updates += 1;
            stats.last_update = Some(now);
            stats.update_max = stats.update_max.max(now.duration_since(started));
        }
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
    let diagnostics = shared.diagnostics;
    let mut report = next;
    let mut ticks = 0u64;
    let mut timer_ticks = 0u64;
    let mut mix_total = Duration::ZERO;
    let mut mix_max = Duration::ZERO;
    let mut wake_late_max = Duration::ZERO;
    let mut handoff_max = Duration::ZERO;
    let mut client_handoffs = 0u64;
    'ticks: while !state.closing {
        if shared.clients.load(Ordering::Acquire) != 0 {
            let handoff = diagnostics.then(Instant::now);
            state = shared
                .wake
                .wait_while(state, |_| shared.clients.load(Ordering::Acquire) != 0)
                .unwrap_or_else(|e| e.into_inner());
            if let Some(handoff) = handoff {
                client_handoffs += 1;
                handoff_max = handoff_max.max(handoff.elapsed());
            }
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
            let waiting = diagnostics.then(Instant::now);
            state = shared
                .wake
                .wait_timeout(state, wait)
                .unwrap_or_else(|e| e.into_inner())
                .0;
            if let Some(waiting) = waiting {
                wake_late_max = wake_late_max.max(waiting.elapsed().saturating_sub(wait));
            }
            // The queue was well above the target, so this wait rendered nothing.
            // The next frame is due from the end of the wait.
            if matches!(pace, Ok(Pace::WaitNs(_))) {
                next = Instant::now();
            }
            continue;
        }
        match pace {
            Ok(Pace::Timer) => {
                if diagnostics {
                    timer_ticks += 1;
                }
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
        let mixing = diagnostics.then(|| (Instant::now(), state.renderer.elapsed_frames));
        if let Err(error) = state.renderer.mix(&mut memory) {
            state.failure = Some(error);
            drop(state);
            // Wake the guest so its next service call observes the actual failure.
            signal();
            return;
        }
        if let Some((mix_started, before)) = mixing
            && state.renderer.elapsed_frames != before
        {
            ticks += 1;
            let cost = mix_started.elapsed();
            mix_total += cost;
            mix_max = mix_max.max(cost);
        }
        if let Some(elapsed) = diagnostics
            .then(|| report.elapsed())
            .filter(|elapsed| *elapsed >= Duration::from_secs(5))
        {
            let active = state
                .renderer
                .voices
                .iter()
                .filter(|voice| {
                    voice.input.in_use != 0 && voice.state == crate::audren::VoiceRun::Started
                })
                .count();
            let empty = state
                .renderer
                .voices
                .iter()
                .filter(|voice| {
                    voice.input.in_use != 0
                        && voice.state == crate::audren::VoiceRun::Started
                        && !voice.valid.iter().any(|valid| *valid)
                })
                .count();
            eprintln!(
                "audren: interval={:.3}s ticks={} expected_hz={:.1} render_hz={:.1} updates={} update_age_ms={:.1} update_max_ms={:.2} mix_mean_ms={:.2} mix_max_ms={:.2} wake_late_max_ms={:.2} handoff_max_ms={:.2} client_handoffs={} timer_ticks={} active_voices={} empty_voices={} phase={:?}",
                elapsed.as_secs_f64(),
                ticks,
                1.0 / frame.as_secs_f64(),
                ticks as f64 / elapsed.as_secs_f64(),
                state.updates,
                state.last_update.unwrap_or(report).elapsed().as_secs_f64() * 1000.0,
                state.update_max.as_secs_f64() * 1000.0,
                mix_total.as_secs_f64() * 1000.0 / ticks.max(1) as f64,
                mix_max.as_secs_f64() * 1000.0,
                wake_late_max.as_secs_f64() * 1000.0,
                handoff_max.as_secs_f64() * 1000.0,
                client_handoffs,
                timer_ticks,
                active,
                empty,
                state.renderer.phase(),
            );
            state.updates = 0;
            state.update_max = Duration::ZERO;
            ticks = 0;
            timer_ticks = 0;
            mix_total = Duration::ZERO;
            mix_max = Duration::ZERO;
            wake_late_max = Duration::ZERO;
            handoff_max = Duration::ZERO;
            client_handoffs = 0;
            report = Instant::now();
        }
        drop(state);
        let handoff = diagnostics.then(Instant::now);
        signal();
        state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handoff) = handoff {
            handoff_max = handoff_max.max(handoff.elapsed());
        }
    }
}
