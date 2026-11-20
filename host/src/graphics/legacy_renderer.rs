use super::*;

pub(super) fn open(
    runtime: &mut nvn_old::native::Runtime,
    cache: &std::path::Path,
    scene: Option<crate::resolution::Scene>,
) -> Result<(), BootFault> {
    eprintln!("graphics: guest NVN backend = nvn-old");
    runtime.set_present_hooks(
        crate::presentation::before,
        crate::presentation::after_legacy,
    );
    runtime
        .set_counter_clock(crate::ticks::now, crate::ticks::HZ)
        .map_err(fault)?;
    let window = input::window::GameWindow::attached();
    let extensions = window.instance_extensions();
    if extensions.is_empty() {
        return Err(fault("SDL game window is not available"));
    }
    runtime
        .open_renderer_preparing_on(
            cache,
            extensions,
            |instance| {
                input::window::GameWindow::attached()
                    .surface(input::window::GraphicsPtr(instance as usize))
                    .0 as u64
            },
            || {
                let window = input::window::GameWindow::attached();
                if window.close_requested() {
                    return Err(nvn_old::native::Error::Unsupported(
                        "window closed during pipeline preparation".into(),
                    ));
                }
                let size = window.client_size();
                Ok(Some([size.width.max(0) as u32, size.height.max(0) as u32]))
            },
        )
        .map_err(fault)?;
    let fsr_enabled = scene.is_some();
    runtime
        .configure_scene(scene.map(|scene| scene.settings))
        .map_err(fault)?;
    if fsr_enabled {
        player::register_scene_consumer();
    }

    Ok(())
}
