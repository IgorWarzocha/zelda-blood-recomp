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
