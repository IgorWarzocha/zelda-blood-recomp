use super::{BootFault, GameWindow, fault};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Display {
    frames: u64,
    next: Option<Instant>,
}
impl Display {
    pub fn present(
        &mut self,
        device: &nvn::Device,
        renderer: &mut vk::GameRenderer,
        source: &nvn::Surface,
        guest_window: u64,
        crop: Option<[u32; 4]>,
        interval: u32,
    ) -> Result<(), BootFault> {
        let window = GameWindow::attached();
        if window.close_requested() {
            return Err(fault("game window closed"));
        }
        let overlay = crate::presentation::before().map_err(fault)?;
        if let Some(next) = self.next.take() {
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        let outcome = device
            .present_attachment(
                renderer,
                source,
                crop,
                drawable_size(&window),
                overlay.as_ref(),
            )
            .map_err(fault)?;
        match outcome {
            vk::PresentOutcome::Displayed(timings) => {
                self.frames = self
                    .frames
                    .checked_add(1)
                    .ok_or_else(|| fault("guest present count exhausted"))?;
                if self.frames == 1 {
                    eprintln!(
                        "nvn: first guest image successfully presented (vk::GameRenderer, retained attachment)"
                    );
                }
                crate::presentation::after(timings).map_err(fault)?;
                platform::frame_trace::guest_presented(
                    guest_window,
                    self.frames,
                    source.identity(),
                    true,
                    source.last_write_value(),
                );
                if interval > 1 {
                    self.next = Some(
                        Instant::now()
                            + Duration::from_nanos(u64::from(interval) * 1_000_000_000 / 60),
                    );
                }
            }
            vk::PresentOutcome::NotDisplayed(reason) => platform::frame_trace::event(
                "wsi_unavailable",
                format_args!("reason={reason:?} window={guest_window}"),
            ),
        }
        Ok(())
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
