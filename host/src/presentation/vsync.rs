//! The reference VI clock is a 60 Hz wall-clock source, not a counted game frame.

use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kernel::{EventId, Handle, HandleObject};

use crate::{active, fault::BootFault};

struct State {
    events: Vec<(EventId, Handle)>,
    stopping: bool,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

pub(crate) struct Vsync {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    notifier: crate::native_threads::EventNotifier,
}

impl Vsync {
    pub(crate) fn new() -> Result<Self, BootFault> {
        let notifier = active::with_rest(|rest| rest.workers.notifier());
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                events: Vec::new(),
                stopping: false,
            }),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        let signal = notifier.clone();
        let thread = std::thread::Builder::new()
            .name("vi-clock".into())
            .spawn(move || {
                let mut epoch = Instant::now();
                let mut tick = 0u64;
                let mut state = worker
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                while !state.stopping {
                    let deadline = epoch
                        + Duration::from_nanos(
                            ((u128::from(tick) + 1) * 1_000_000_000 / 60) as u64,
                        );
                    let now = Instant::now();
                    if deadline > now {
                        state = worker
                            .wake
                            .wait_timeout(state, deadline - now)
                            .unwrap_or_else(|error| error.into_inner())
                            .0;
                        continue;
                    }
                    if now.saturating_duration_since(deadline) > Duration::from_millis(100) {
                        // A suspend/debugger stall emits one tick, never a catch-up burst.
                        epoch = now;
                        tick = 0;
                    } else {
                        tick += 1;
                    }
                    let events = state.events.clone();
                    drop(state);
                    for (event, _) in events {
                        signal.signal(event);
                    }
                    state = worker
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                }
            })
            .map_err(|error| fault(format!("cannot start VI clock: {error}")))?;
        Ok(Self {
            shared,
            thread: Some(thread),
            notifier,
        })
    }

    pub(crate) fn bind(&self, event: EventId) -> Result<(), BootFault> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err(fault("VI clock is not running"));
        }
        let mut state = self
            .shared
            .state
            .lock()
            .map_err(|_| fault("VI clock lock poisoned"))?;
        if state.stopping {
            return Err(fault("VI clock is stopping"));
        }
        if !state.events.iter().any(|(id, _)| *id == event) {
            if state.events.len() >= 16 {
                return Err(fault("more than sixteen VI clock events"));
            }
            let owner = active::with_kernel(|kernel| {
                kernel
                    .copy_readable_event(event)
                    .map(Handle::from_raw)
                    .map_err(|detail| BootFault::Kernel { pc: 0, detail })
            })?;
            state.events.push((event, owner));
        }
        Ok(())
    }
}

impl Drop for Vsync {
    fn drop(&mut self) {
        {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.stopping = true;
            self.shared.wake.notify_all();
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut state = self
            .shared
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for (_, owner) in state.events.drain(..) {
            self.notifier.close(owner);
        }
    }
}

pub(crate) fn event_id(handle: Handle) -> Result<EventId, BootFault> {
    active::with_kernel(|kernel| {
        match kernel
            .handles
            .get(handle)
            .map_err(|detail| BootFault::Kernel { pc: 0, detail })?
        {
            Some(HandleObject::Event {
                id,
                end: kernel::EventEnd::Writable,
            }) => Ok(*id),
            _ => Err(fault("VI event has no writable kernel handle")),
        }
    })
}

fn fault(detail: impl Into<String>) -> BootFault {
    BootFault::Graphics {
        detail: detail.into(),
    }
}
