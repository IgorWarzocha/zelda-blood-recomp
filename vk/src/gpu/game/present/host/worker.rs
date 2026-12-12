//! Host-only refreshes reuse immutable pixels, not guest present receipts.
use super::super::acquire::GuestAcquireTrace;
use super::*;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(100);
const IMAGE: u64 = 1;
const GUEST_DISPOSITION: &str = "wsi_guest_disposition";

struct Display {
    crop: vk::Rect2D,
    extent: vk::Extent2D,
    overlay: Option<PresentOverlay>,
    needs_redraw: bool,
}

struct Availability {
    started: Instant,
    guest: [u64; 5],
    refresh: [u64; 5],
}

pub(super) fn run(
    mut renderer: GameRenderer,
    receiver: mpsc::Receiver<Request>,
    stopping: &AtomicBool,
) {
    let mut pending: Option<Frame> = None;
    let mut current: Option<Display> = None;
    let started = Instant::now();
    let mut next = started + REFRESH;
    let mut next_guest = started;
    let mut availability = Availability {
        started,
        guest: [0; 5],
        refresh: [0; 5],
    };
    let mut refreshes = 0u64;
    let result = (|| -> Result<(), Error> {
        loop {
            if pending.is_none() {
                let timeout = next.saturating_duration_since(Instant::now());
                match receiver.recv_timeout(timeout) {
                    Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Ok(Request::Frame(frame)) => pending = Some(frame),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            if pending.is_some() && next_guest > next {
                // A delayed guest image must not starve a retained UI redraw.
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            } else if let Some(frame) = pending.as_ref()
                && frame.producer.ready_within(
                    frame.submitted,
                    next.saturating_duration_since(Instant::now()),
                )?
            {
                // Keep phase when the image is early, not when the producer
                // missed its deadline. A stall must not bank catch-up frames.
                let ready = Instant::now();
                let pace = next_guest.saturating_duration_since(ready);
                if !pace.is_zero() {
                    std::thread::sleep(pace);
                }
                next_guest = next_guest.max(ready) + frame.spacing;
                if let Some(check) = pending.as_mut().and_then(|f| f.validate.take()) {
                    check()?;
                }
                let frame = pending.as_ref().ok_or(Error::Phase)?;
                let dependency = frame.producer.queue_dependency(frame.submitted)?;
                if current.is_some() {
                    renderer.destroy_texture(IMAGE)?;
                }
                let frame = pending.take().ok_or(Error::Phase)?;
                renderer.external_dependency = Some(dependency);
                renderer.graphics.images.insert(IMAGE, frame.texture);
                let display = current.insert(Display {
                    crop: frame.crop,
                    extent: frame.extent,
                    overlay: frame.overlay,
                    needs_redraw: true,
                });
                let mut trace = platform::frame_trace::event_enabled(GUEST_DISPOSITION)
                    .then(GuestAcquireTrace::default);
                let outcome = renderer.present_host_image_overlay(
                    IMAGE,
                    display.crop,
                    display.extent,
                    display.overlay.as_ref(),
                    WsiSource::Guest {
                        stopping,
                        trace: trace.as_mut(),
                    },
                );
                // Failed replacements keep the host deadline armed. A new
                // completed source replaces pixels, not its retry obligation.
                if let Ok(PresentOutcome::Displayed(_)) = &outcome {
                    display.needs_redraw = false;
                    next = Instant::now() + REFRESH;
                }
                if let Ok(outcome) = &outcome {
                    availability.observe(outcome, false);
                }
                let error = outcome.as_ref().err().copied();
                let reply = (frame.reply)(outcome);
                if let Some(trace) = trace {
                    // The native reply owns the credit through publication.
                    // Its final publication may have put the trace in drain.
                    platform::frame_trace::tail(
                        GUEST_DISPOSITION,
                        format_args!(
                            "host_owner={} producer={:?} probes={} first_unavailable={:?} acquire_end={:?} acquire_ns={} pace_request_ns={} outcome={:?} reply={reply:?}",
                            renderer.lifetime.owner,
                            frame.submitted,
                            trace.probes,
                            trace.first_unavailable,
                            trace.end,
                            trace.elapsed_ns,
                            pace.as_nanos(),
                            outcome.map(|o| o.map(|_| ())),
                        ),
                    );
                }
                reply?;
                if let Some(error) = error {
                    return Err(error);
                }
            }
            if Instant::now() >= next {
                // Rearm before trying WSI, including an unavailable surface.
                // Continuous guest failures cannot suppress or spin this path.
                next = Instant::now() + REFRESH;
                let hooks = *HOOKS.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(display) = &mut current {
                    if let Some(hooks) = hooks {
                        let (overlay, [width, height]) = (hooks.before)().map_err(hook_error)?;
                        let extent = vk::Extent2D { width, height };
                        display.needs_redraw |= overlay.is_some()
                            || display.overlay.is_some()
                            || display.extent != extent;
                        display.overlay = overlay;
                        display.extent = extent;
                    }
                    if display.needs_redraw {
                        let outcome = renderer.present_host_image_overlay(
                            IMAGE,
                            display.crop,
                            display.extent,
                            display.overlay.as_ref(),
                            WsiSource::HostRefresh,
                        )?;
                        availability.observe(&outcome, true);
                        if let PresentOutcome::Displayed(_) = outcome {
                            display.needs_redraw = false;
                            refreshes += 1;
                            if refreshes.is_power_of_two() {
                                eprintln!(
                                    "vk: host-only retained-frame redraws={refreshes}; no guest present, FPS, movie delivery or completion receipt"
                                );
                            }
                        }
                    }
                }
            }
        }
    })();
    if let Err(error) = result {
        renderer.lifetime.faulted.store(true, Ordering::Release);
        eprintln!("vk: independent host presentation failed: {error:?}");
        if let Some(frame) = pending {
            frame.fail(&renderer.logical.device, error);
        }
        // Each accepted copy has its own callback and lifetime, including
        // frames queued behind the failed display. Keep draining until the
        // original sender closes so an in-flight handoff cannot race the last
        // empty check and silently lose its callback or copy owner.
        for request in receiver {
            match request {
                Request::Frame(frame) => frame.fail(&renderer.logical.device, error),
                Request::Stop => break,
            }
        }
    }
}

impl Availability {
    fn observe<T>(&mut self, outcome: &PresentOutcome<T>, refresh: bool) {
        let index = match outcome {
            PresentOutcome::Displayed(_) => 0,
            PresentOutcome::NotDisplayed(PresentUnavailable::Timeout) => 1,
            PresentOutcome::NotDisplayed(PresentUnavailable::NotReady) => 2,
            PresentOutcome::NotDisplayed(PresentUnavailable::OutOfDate) => 3,
            PresentOutcome::NotDisplayed(PresentUnavailable::SurfaceUnavailable) => 4,
        };
        let counts = if refresh {
            &mut self.refresh
        } else {
            &mut self.guest
        };
        counts[index] = counts[index].saturating_add(1);
        if index != 0 && counts[index].is_power_of_two() {
            let event = if refresh { "host-refresh" } else { "guest" };
            eprintln!(
                "vk: host presentation availability elapsed_ms={} event={event} outcome_index={index} guest={:?} host_refresh={:?} order=displayed,timeout,not_ready,out_of_date,surface_unavailable; cumulative actual outcomes, host refresh never advances guest receipts",
                self.started.elapsed().as_millis(),
                self.guest,
                self.refresh,
            );
        }
    }
}

fn hook_error(error: String) -> Error {
    eprintln!("vk: host overlay hook failed: {error}");
    Error::Present {
        stage: "host_overlay_hook",
        result: vk::Result::ERROR_UNKNOWN.as_raw(),
    }
}
