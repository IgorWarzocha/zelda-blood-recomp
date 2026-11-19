use super::{BootFault, GameWindow, fault};
use std::{sync::OnceLock, time::Instant};

#[derive(Default)]
pub(super) struct Display {
    presenter: Option<nvn::Presenter>,
    observed: u64,
    unavailable: u8,
}

impl Display {
    pub fn present(
        &mut self,
        device: &mut nvn::Device,
        source: &nvn::Surface,
        crop: Option<[u32; 4]>,
        interval: u32,
    ) -> Result<Option<nvn::Submission>, BootFault> {
        let window = GameWindow::attached();
        if window.close_requested() {
            return Err(fault("game window closed"));
        }
        crate::presentation::check_focus().map_err(fault)?;
        let overlay = player::prepare_frame().map_err(fault)?;
        let size = if window.minimized() {
            [0, 0]
        } else {
            let size = window.client_size();
            [size.width.max(0) as u32, size.height.max(0) as u32]
        };
        let presenter = match &mut self.presenter {
            Some(presenter) => presenter,
            slot => slot.insert(device.presenter().map_err(fault)?),
        };
        let overlay = overlay.as_ref().map(|p| nvn::PresentOverlay {
            width: p.width,
            height: p.height,
            rgba: &p.rgba,
        });
        let mut callback = Ok(());
        let outcome = presenter
            .present(device, source, size, crop, interval, overlay, |sample| {
                if callback.is_ok() {
                    callback = observed(&mut self.observed, sample);
                }
            })
            .map_err(fault)?;
        callback?;
        match outcome {
            nvn::PresentOutcome::Queued { copy, .. } => Ok(Some(copy)),
            nvn::PresentOutcome::Skipped(reason, copy) => {
                let reason_bit = 1 << (reason as u8);
                if self.unavailable & reason_bit == 0 {
                    self.unavailable |= reason_bit;
                    eprintln!("nvn: native image not displayed: {reason:?} (first occurrence)");
                }
                Ok(copy)
            }
        }
    }
}

fn observed(frame: &mut u64, sample: nvn::PresentSample) -> Result<(), BootFault> {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let now_ns =
        u64::try_from(EPOCH.get_or_init(Instant::now).elapsed().as_nanos()).unwrap_or(u64::MAX);
    *frame = frame
        .checked_add(1)
        .ok_or_else(|| fault("observed presentation count exhausted"))?;
    if *frame == 1 {
        eprintln!(
            "nvn: first guest image successfully presented (native WSI present id={})",
            sample.id
        );
    }
    platform::frame_trace::event(
        "native_wsi_observed",
        format_args!(
            "frame={frame} present_id={} acquire_ns={} present_ns={}",
            sample.id, sample.acquire_ns, sample.present_ns
        ),
    );
    player::presented(player::PresentSample {
        now_ns,
        acquire_ns: sample.acquire_ns,
        present_ns: sample.present_ns,
        gpu_ns: 0,
        replay_ns: 0,
        gpu_frame_ns: None,
        vram_usage_budget: None,
        native_pipelines: None,
        preparation_capture_only: false,
    })
    .map_err(fault)
}
