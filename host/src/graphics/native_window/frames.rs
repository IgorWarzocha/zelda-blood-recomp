use super::{BootFault, GameWindow, fault};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
#[derive(Default)]
pub(super) struct Display {
    frames: Arc<AtomicU64>,
}
impl Display {
    pub fn present(
        &mut self,
        device: &mut nvn::Device,
        renderer: &mut vk::GameRenderer,
        source: &nvn::Surface,
        guest_window: u64,
        crop: Option<[u32; 4]>,
        interval: u32,
    ) -> Result<nvn::Submission, BootFault> {
        let window = GameWindow::attached();
        if window.close_requested() {
            return Err(fault("game window closed"));
        }
        let overlay = crate::presentation::before().map_err(fault)?;
        let frames = self.frames.clone();
        let id = source.identity();
        let writer = source.last_write_value();
        let spacing = if interval > 1 {
            Duration::from_nanos(u64::from(interval) * 1_000_000_000 / 60)
        } else {
            Duration::ZERO
        };
        device.present_attachment(renderer, source, crop, drawable_size(&window), overlay.as_ref(), spacing, move |result| {
            match result? {
                vk::PresentOutcome::Displayed(timings) => {
                    let frame = frames.fetch_add(1, Ordering::Relaxed) + 1;
                    if frame == 1 {
                        eprintln!("nvn: first guest image successfully presented (vk::GameRenderer, retained attachment)");
                    }
                    crate::presentation::after(timings).map_err(|e| {
                        eprintln!("present publication: {e}");
                        vk::Error::Device
                    })?;
                    platform::frame_trace::guest_presented(guest_window, frame, id, true, writer);
                }
                vk::PresentOutcome::NotDisplayed(reason) => platform::frame_trace::event("wsi_unavailable", format_args!("reason={reason:?} window={guest_window}")),
            }
            Ok(())
        }).map_err(fault)
    }
}
pub(super) fn drawable_size(window: &GameWindow) -> [u32; 2] {
    if window.minimized() {
        [0, 0]
    } else {
        let s = window.client_size();
        [s.width.max(0) as u32, s.height.max(0) as u32]
    }
}
