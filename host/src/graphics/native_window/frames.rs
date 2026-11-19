use super::{BootFault, GameWindow, fault};
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

#[derive(Default)]
pub(super) struct Display {
    presenter: Option<nvn::Presenter>,
    unavailable: u8,
}

impl Display {
    pub(super) fn adopt(&mut self, presenter: nvn::Presenter) -> Result<(), BootFault> {
        if self.presenter.is_some() {
            return Err(fault("game window already owns a presenter"));
        }
        self.presenter = Some(presenter);
        Ok(())
    }

    pub fn present(
        &mut self,
        device: &mut nvn::Device,
        source: &nvn::Surface,
        guest_window: u64,
        crop: Option<[u32; 4]>,
        interval: u32,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        let window = GameWindow::attached();
        if window.close_requested() {
            return Err(fault("game window closed"));
        }
        crate::presentation::check_focus().map_err(fault)?;
        let overlay = player::prepare_frame().map_err(fault)?;
        let size = drawable_size(&window);
        let presenter = match &mut self.presenter {
            Some(presenter) => presenter,
            slot => slot.insert(device.presenter().map_err(fault)?),
        };
        let overlay = overlay.as_ref().map(|p| nvn::PresentOverlay {
            width: p.width,
            height: p.height,
            rgba: &p.rgba,
        });
        let outcome = presenter
            .present(
                device,
                source,
                guest_window,
                size,
                crop,
                interval,
                overlay,
                observed,
            )
            .map_err(fault)?;
        match outcome {
            nvn::PresentOutcome::Scheduled(copy) => Ok(Some(copy)),
            nvn::PresentOutcome::Skipped(reason) => {
                platform::frame_trace::event(
                    "wsi_unavailable",
                    format_args!(
                        "reason={reason:?} window={guest_window} source={}",
                        source.identity()
                    ),
                );
                let reason_bit = 1 << (reason as u8);
                if self.unavailable & reason_bit == 0 {
                    self.unavailable |= reason_bit;
                    eprintln!("nvn: native image not displayed: {reason:?} (first occurrence)");
                }
                Ok(None)
            }
        }
    }
}

pub(super) fn drawable_size(window: &GameWindow) -> [u32; 2] {
    if window.minimized() {
        [0, 0]
    } else {
        let size = window.client_size();
        [size.width.max(0) as u32, size.height.max(0) as u32]
    }
}

fn observed(sample: nvn::PresentSample) -> Result<(), String> {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    static OBSERVED: AtomicU64 = AtomicU64::new(0);
    let now_ns =
        u64::try_from(EPOCH.get_or_init(Instant::now).elapsed().as_nanos()).unwrap_or(u64::MAX);
    let frame = OBSERVED
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
        .map_err(|_| "observed presentation count exhausted")?
        + 1;
    if frame == 1 {
        eprintln!(
            "nvn: first guest image successfully presented (native WSI present id={})",
            sample.id
        );
    }
    player::presented(player::PresentSample {
        now_ns,
        acquire_ns: sample.acquire_ns,
        present_ns: sample.present_ns,
        gpu_ns: sample.verdict_ns,
        replay_ns: 0,
        gpu_frame_ns: None,
        vram_usage_budget: None,
        native_pipelines: None,
        preparation_capture_only: false,
    })
    .map_err(|e| e.to_string())?;
    let ticket = Some(sample.copy);
    platform::frame_trace::guest_presented(sample.window, frame, sample.source, true, ticket);
    platform::frame_trace::event(
        "present_publication",
        format_args!(
            "backend=nvn window={} frame={frame} source={} ticket={ticket:?} present_id={} acquire_ns={} present_ns={} completion_wait_ns={}",
            sample.window,
            sample.source,
            sample.id,
            sample.acquire_ns,
            sample.present_ns,
            sample.verdict_ns
        ),
    );
    Ok(())
}
