//! Player UI hooks for the native guest's real present path.

mod focus {
    //! SDL publishes real focus into the shared OE state, without guest-thread TLS.

    use std::sync::{Arc, Mutex, OnceLock, Weak};

    use input::{Focus, GameWindow, Presenter};

    use crate::{fault::BootFault, system_calls::State};

    static SYSTEM: OnceLock<Weak<Mutex<State>>> = OnceLock::new();
    static FAILURE: OnceLock<Mutex<Option<String>>> = OnceLock::new();

    pub(crate) fn bind_system(system: Arc<Mutex<State>>) -> Result<(), BootFault> {
        SYSTEM
            .set(Arc::downgrade(&system))
            .map_err(|_| fault("presentation system state already bound"))?;
        GameWindow::attached().set_presenter(Presenter {
            focus: changed,
            ..Presenter::default()
        });
        if let Some(focus) = GameWindow::attached().focus() {
            changed(focus);
        }
        check().map_err(fault)
    }

    fn changed(focus: Focus) {
        let Some(system) = SYSTEM.get().and_then(Weak::upgrade) else {
            return;
        };
        let result = system
            .lock()
            .map_err(|_| "OE focus state lock poisoned".to_string())
            .and_then(|mut state| {
                state
                    .set_focus(focus == Focus::In)
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = result {
            eprintln!("presentation: {error}");
            if let Ok(mut failure) = FAILURE.get_or_init(|| Mutex::new(None)).lock() {
                if failure.is_none() {
                    *failure = Some(error);
                }
            }
        }
    }

    pub(crate) fn check() -> Result<(), String> {
        let failure = FAILURE
            .get_or_init(|| Mutex::new(None))
            .lock()
            .map_err(|_| "focus failure lock poisoned".to_string())?;
        match &*failure {
            Some(error) => Err(error.clone()),
            None => Ok(()),
        }
    }

    fn fault(detail: impl Into<String>) -> BootFault {
        BootFault::Graphics {
            detail: detail.into(),
        }
    }
}
mod vsync {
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
                let epoch = Instant::now();
                let mut tick = 0u64;
                let mut late_wakes = 0u64;
                let mut coalesced = 0u64;
                let mut worst_late_us = 0u128;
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
                    // A physical VI event represents the current edge, not a
                    // backlog of frames. Coalesce ALL missed periods, including
                    // ordinary scheduler stalls shorter than 100 ms. Otherwise
                    // a woken guest can clear the event between our catch-up
                    // signals and run several frames with no refresh interval.
                    // Keep the original phase; do not drift by restarting the
                    // clock at each late wake. +1 ns inverts the rounded-down
                    // rational deadline above at its exact boundary.
                    let current = (((now.duration_since(epoch).as_nanos() + 1) * 60)
                        / 1_000_000_000) as u64;
                    let current = current.max(tick + 1);
                    let skipped = current - (tick + 1);
                    tick = current;
                    if skipped != 0 {
                        late_wakes += 1;
                        coalesced += skipped;
                        let late_us = now.duration_since(deadline).as_micros();
                        worst_late_us = worst_late_us.max(late_us);
                        // Bounded evidence from actual execution, not frame/GPU
                        // completion counts or a timing probe.
                        if late_wakes <= 8 || (late_wakes.is_power_of_two() && late_wakes <= 256) {
                            eprintln!(
                                "vi.clock late_wakes={late_wakes} coalesced_periods={coalesced} late_us={late_us} worst_late_us={worst_late_us} tick={tick}"
                            );
                        }
                    }
                    let events = state.events.clone();
                    drop(state);
                    for (event, handle) in events {
                        platform::frame_trace::event("vi_signal", format_args!("tick={tick} event={event:?} handle={handle:?} skipped={skipped}"));
                        signal.signal(event);
                    }
                    state = worker
                        .state
                        .lock()
                        .unwrap_or_else(|error| error.into_inner());
                }
                if late_wakes != 0 {
                    eprintln!(
                        "vi.clock final late_wakes={late_wakes} coalesced_periods={coalesced} worst_late_us={worst_late_us} tick={tick}"
                    );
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
}
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use crate::fault::BootFault;

pub(crate) use focus::{bind_system, check as check_focus};
pub(crate) use vsync::{Vsync, event_id};

pub(crate) fn install(
    settings: cfg::Settings,
    profile: &Path,
    fsr_assets: &Path,
) -> Result<(), BootFault> {
    // Bound the private presentation clock in the profiler's monotonic domain
    // once at installation, without enabling per-frame causal accounting.
    let before = platform::time::now_ns();
    let private_ns = now_ns();
    let after = platform::time::now_ns();
    if let (Ok(before_ns), Ok(after_ns)) = (before, after) {
        eprintln!(
            "present.clock_bridge: private_ns={private_ns} monotonic_before_ns={before_ns} monotonic_after_ns={after_ns}"
        );
    }
    player::install(settings, profile, fsr_assets).map_err(|error| BootFault::Media {
        detail: error.to_string(),
    })?;
    vk::install_host_overlay_hooks(host_overlay);
    Ok(())
}

fn host_overlay() -> Result<(Option<vk::PresentOverlay>, [u32; 2]), String> {
    let size = input::window::GameWindow::attached().client_size();
    let overlay = player::prepare_frame().map_err(|error| error.to_string())?;
    Ok((
        overlay.map(|frame| vk::PresentOverlay {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba,
        }),
        [size.width.max(0) as u32, size.height.max(0) as u32],
    ))
}

pub(crate) fn observe_native_work(device: &nvn::Device) -> Result<(), BootFault> {
    let progress = device.work_progress();
    player::register_native_work(move || {
        let sample = progress()?;
        Some(player::NativeWork {
            ops: sample.ops,
            programs: sample.programs,
            submitted: sample.submitted,
            completed: sample.completed,
        })
    })
    .map_err(|error| BootFault::Media {
        detail: error.to_string(),
    })
}

pub(crate) fn before() -> Result<Option<vk::PresentOverlay>, String> {
    check_focus()?;
    player::prepare_frame()
        .map(|frame| {
            frame.map(|frame| vk::PresentOverlay {
                width: frame.width,
                height: frame.height,
                rgba: frame.rgba,
            })
        })
        .map_err(|error| error.to_string())
}

pub(crate) fn after_native(timings: vk::PresentTimings) -> Result<(), String> {
    FIRST_DISPLAY.get_or_init(Instant::now);
    player::presented(player::PresentSample {
        now_ns: now_ns(),
        acquire_ns: timings.acquire_ns,
        present_ns: timings.present_ns,
        vram_usage_budget: timings.vram_usage_budget,
    })
    .map_err(|error| error.to_string())
}

static FIRST_DISPLAY: OnceLock<Instant> = OnceLock::new();

pub(crate) fn first_displayed_present_time() -> Option<Instant> {
    FIRST_DISPLAY.get().copied()
}

fn now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}
