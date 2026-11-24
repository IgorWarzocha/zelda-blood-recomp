//! Bind current target and live owners without enumerating retained history.
use super::{BootFault, State, fault, native_backend, native_scene};
use std::path::{Path, PathBuf};

pub(super) fn initialize(
    guest: &mut native_backend::GuestDevice,
    cache: &Path,
) -> Result<PathBuf, BootFault> {
    let root = cache.join("native-source");
    guest
        .device
        .set_pipeline_cache_directory(&cache.join("vulkan-pipelines"))
        .map_err(fault)?;
    guest.shaders.initialize_live(&root, guest.device.caps())?;
    guest
        .commands
        .initialize_pipelines(&mut guest.shaders, &root);
    Ok(root)
}

impl State {
    pub(crate) fn open_renderer(
        &mut self,
        cache: &Path,
        scene: Option<crate::resolution::Scene>,
    ) -> Result<(), BootFault> {
        let mut guest = native_backend::lock_device(&self.device)?;
        let guest = &mut *guest;
        crate::presentation::observe_native_work(&guest.device)?;
        let root = initialize(guest, cache)?;
        guest.shaders.start_shader_lead(&root, guest.device.caps());
        eprintln!(
            "nvn: pipeline preparation finished native=true compiler={}; live request owners ready, historical inventory owned offline; graphics_miss_receipts=true",
            shader::native::compiler_identity()
        );
        if let Some(scene) = scene {
            guest.scene = Some(native_scene::State::new(
                &mut guest.device,
                &scene.settings,
                scene.input,
            )?);
            player::register_scene_consumer();
        }
        Ok(())
    }
}
