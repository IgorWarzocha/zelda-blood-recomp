//! Full retained-inventory preparation has an explicit exclusive offline owner.
use super::{BootFault, bootstrap, native_backend::GuestDevice, native_window};
use std::path::{Path, PathBuf};

pub(crate) fn prepare(profile: &Path, cancel: Option<PathBuf>) -> Result<bool, BootFault> {
    // This guard outlives the device, its preparation cohorts and owned children.
    let _profile = crate::profile_owner::Lease::acquire(profile)?;
    let _window = input::GameWindow::open();
    let cache = profile.join("shader-cache");
    let mut guest = GuestDevice::open(&cache)?;
    let root = bootstrap::initialize(&mut guest, &cache)?;
    let mut screen = native_window::Screen::new(cancel);
    let renderer = &mut guest.renderer;
    eprintln!(
        "nvn: offline pipeline preparation PREPARING native=true compiler={}; retained compute and graphics inventory",
        shader::native::compiler_identity()
    );
    let compute =
        guest
            .shaders
            .prepare_startup(&mut guest.device, &root, |_, phase, done, total| {
                screen.show(renderer, phase, done, total)
            })?;
    let graphics = guest.commands.prepare_graphics_startup(
        &mut guest.shaders,
        &mut guest.device,
        &root,
        |_, done, total| screen.show(renderer, "Known graphics pipelines", done, total),
    )?;
    screen.finish(renderer)?;
    // Drop the owners before reporting completion. Their teardown drains
    // accepted source work and reaps owned compiler children.
    drop(guest);
    eprintln!(
        "nvn: offline pipeline preparation finished native=true compiler={} compute_complete={compute} graphics_complete={graphics}; retained inventory only",
        shader::native::compiler_identity()
    );
    Ok(compute && graphics)
}
