//! Host-only refreshes reuse immutable pixels, not guest present receipts.
use super::*;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const REFRESH: Duration = Duration::from_millis(100);
const IMAGE: u64 = 1;

struct Display {
    crop: vk::Rect2D,
    extent: vk::Extent2D,
    overlay: Option<PresentOverlay>,
    needs_redraw: bool,
}

pub(super) fn run(mut renderer: GameRenderer, receiver: mpsc::Receiver<Request>) {
    let mut pending: Option<Frame> = None;
    let mut current: Option<Display> = None;
    let mut next = Instant::now() + REFRESH;
    let mut refreshes = 0u64;
    let result = (|| -> Result<(), Error> {
        loop {
            let timeout = if pending.is_some() {
                Duration::from_millis(1)
            } else {
                next.saturating_duration_since(Instant::now())
            };
            match receiver.recv_timeout(timeout) {
                Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                Ok(Request::Frame(frame)) => {
                    if pending.is_some() {
                        let _ = frame.reply.send(Err(Error::Phase));
                        return Err(Error::Phase);
                    }
                    pending = Some(frame);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            if let Some(frame) = pending.as_ref()
                && frame
                    .producer
                    .poll()?
                    .is_some_and(|done| done.covers(frame.submitted))
            {
                let frame = pending.take().ok_or(Error::Phase)?;
                renderer.external_dependency =
                    Some(frame.producer.queue_dependency(frame.submitted)?);
                if current.is_some() {
                    renderer.destroy_texture(IMAGE)?;
                }
                renderer.graphics.images.insert(IMAGE, frame.texture);
                current = Some(Display {
                    crop: frame.crop,
                    extent: frame.extent,
                    overlay: frame.overlay,
                    needs_redraw: true,
                });
                let display = current.as_mut().ok_or(Error::Phase)?;
                let outcome = renderer.present_host_image_overlay(
                    IMAGE,
                    display.crop,
                    display.extent,
                    display.overlay.as_ref(),
                    false,
                );
                if let Ok(PresentOutcome::Displayed(_)) = &outcome {
                    display.needs_redraw = false;
                    accepted()?;
                }
                let error = outcome.as_ref().err().copied();
                let _ = frame.reply.send(outcome);
                if let Some(error) = error {
                    return Err(error);
                }
                next = Instant::now() + REFRESH;
            }
            if Instant::now() >= next {
                next = Instant::now() + REFRESH;
                let hooks = *HOOKS.lock().unwrap_or_else(|p| p.into_inner());
                if let (Some(display), Some(hooks)) = (&mut current, hooks) {
                    let (overlay, [width, height]) = (hooks.before)().map_err(hook_error)?;
                    let extent = vk::Extent2D { width, height };
                    let redraw = display.needs_redraw
                        || overlay.is_some()
                        || display.overlay.is_some()
                        || display.extent != extent;
                    display.overlay = overlay;
                    display.extent = extent;
                    display.needs_redraw = redraw;
                    if redraw
                        && let PresentOutcome::Displayed(_) = renderer.present_host_image_overlay(
                            IMAGE,
                            display.crop,
                            display.extent,
                            display.overlay.as_ref(),
                            true,
                        )?
                    {
                        display.needs_redraw = false;
                        (hooks.after)().map_err(hook_error)?;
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
    })();
    if let Err(error) = result {
        renderer.lifetime.faulted.store(true, Ordering::Release);
        eprintln!("vk: independent host presentation failed: {error:?}");
        if let Some(frame) = pending {
            let _ = frame.reply.send(Err(error));
        }
    }
}

fn accepted() -> Result<(), Error> {
    let hooks = *HOOKS.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(hooks) = hooks {
        (hooks.after)().map_err(hook_error)?;
    }
    Ok(())
}

fn hook_error(error: String) -> Error {
    eprintln!("vk: host overlay hook failed: {error}");
    Error::Present {
        stage: "host_overlay_hook",
        result: vk::Result::ERROR_UNKNOWN.as_raw(),
    }
}
