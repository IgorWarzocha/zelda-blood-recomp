//! Player UI hooks for the native guest's real present path.

mod focus;
mod vsync;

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
    selection: crate::graphics::Selection,
) -> Result<(), BootFault> {
    let _ = now_ns();
    player::install(settings, profile, fsr_assets).map_err(|error| BootFault::Media {
        detail: error.to_string(),
    })?;
    if matches!(selection, crate::graphics::Selection::Legacy) {
        nvn_old::native::install_host_overlay_hooks(host_overlay);
    }
    Ok(())
}

fn host_overlay() -> Result<(Option<nvn_old::native::PresentOverlay>, [u32; 2]), String> {
    let size = input::window::GameWindow::attached().client_size();
    let overlay = player::prepare_frame().map_err(|error| error.to_string())?;
    Ok((
        overlay.map(|frame| nvn_old::native::PresentOverlay {
            width: frame.width,
            height: frame.height,
            rgba: frame.rgba,
        }),
        [size.width.max(0) as u32, size.height.max(0) as u32],
    ))
}

pub(crate) fn before() -> Result<Option<nvn_old::native::PresentOverlay>, String> {
    check_focus()?;
    player::prepare_frame()
        .map(|frame| {
            frame.map(|frame| nvn_old::native::PresentOverlay {
                width: frame.width,
                height: frame.height,
                rgba: frame.rgba,
            })
        })
        .map_err(|error| error.to_string())
}

pub(crate) fn after(timings: nvn_old::native::PresentTimings) -> Result<(), String> {
    player::presented(player::PresentSample {
        now_ns: now_ns(),
        acquire_ns: timings.acquire_ns,
        gpu_ns: timings.gpu_ns,
        present_ns: timings.present_ns,
        replay_ns: timings.replay_ns,
        vram_usage_budget: timings.vram_usage_budget,
        native_pipelines: timings.native_pipelines,
        preparation_capture_only: timings.preparation_capture_only,
        gpu_frame_ns: timings.gpu_frame_ns,
    })
    .map_err(|error| error.to_string())
}

fn now_ns() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START
        .get_or_init(Instant::now)
        .elapsed()
        .as_nanos()
        .min(u64::MAX as u128) as u64
}
