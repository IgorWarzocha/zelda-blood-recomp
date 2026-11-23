//! Bind the game's generated resolution alternatives before guest initialization.
use std::path::Path;

use crate::{error::Error, fault::BootFault};
use compiled_guest::NativeGuest;

pub(crate) struct Configuration {
    pub settings: cfg::Settings,
    pub scene: Option<Scene>,
    pub parameters: Option<cfg::SceneParams>,
}

pub(crate) struct Scene {
    pub input: [u32; 2],
    pub settings: nvn::scene::SceneSettings,
}

pub(crate) fn configure(
    native: &mut NativeGuest,
    profile: &Path,
    assets: &Path,
) -> Result<Configuration, Error> {
    let table = native
        .patch_table()
        .map_err(|error| fault(error.to_string()))?;
    let (set, projection) = match table.sets.as_slice() {
        [set] => (set, false),
        [set, projection]
            if projection.name == "oot_fsr_projection"
                && projection.env == "ZELDA_FSR_PROJECTION_JITTER"
                && !projection.default_on =>
        {
            (set, true)
        }
        _ => {
            return Err(fault(
                "this game requires its generated oot_native1080 patch table",
            ));
        }
    };
    if set.name != "oot_native1080" || set.env != "TOTK_PATCH_OOT_NATIVE1080" || set.default_on {
        return Err(fault("generated resolution patch contract mismatch"));
    }
    let (settings, resolution) =
        configure_settings(profile, table.page).map_err(|error| fault(error.to_string()))?;
    let preset =
        cfg::FsrPreset::from_settings(&settings).map_err(|error| fault(error.to_string()))?;
    let sizes = resolution
        .sizes()
        .map_err(|error| fault(error.to_string()))?;
    let enabled = sizes.output.width != 0;
    let parameters = match table.scene {
        Some(scene)
            if scene.set_index == 0 && scene.offset == cfg::PatchPage::SCENE_SIZE as u32 =>
        {
            resolution
                .typed_scene_params()
                .map_err(|error| fault(error.to_string()))?
        }
        Some(_) => return Err(fault("generated scene parameter contract mismatch")),
        None if preset.enabled() => {
            return Err(fault(
                "FSR presets require a fully regenerated native guest with scene parameters; fixed-1080 libraries cannot render lower-resolution scenes",
            ));
        }
        None => None,
    };
    // The ordinary scene uses the original guest projection. Injected phase
    // is diagnostic-only until the world and screen-space consumers can share
    // it without destabilizing pixels that lack reliable temporal history.
    let diagnostic_jitter = projection
        && preset == cfg::FsrPreset::Quality
        && std::env::var_os("ZELDA_FSR_PROJECTION_JITTER").is_some_and(|v| v == "1");
    let flags = [enabled, diagnostic_jitter];
    native
        .configure_patches(&flags[..1 + usize::from(projection)])
        .map_err(|error| fault(error.to_string()))?;
    if preset == cfg::FsrPreset::Quality {
        eprintln!(
            "resolution: Quality world projection jitter={diagnostic_jitter} generated_owner={projection} (host injection is diagnostic-only)"
        );
    }
    eprintln!(
        "resolution: oot_native1080={enabled} output={}x{} scene={}x{} FSR={} before guest initialization; aspect-fit linear presentation",
        sizes.output.width,
        sizes.output.height,
        sizes.scene.width,
        sizes.scene.height,
        preset.name(),
    );
    let scene = if preset.enabled() {
        Some(Scene {
            input: [sizes.scene.width, sizes.scene.height],
            settings: nvn::scene::SceneSettings {
                assets: assets.to_path_buf(),
                output_width: sizes.output.width,
                output_height: sizes.output.height,
                sharpness: (settings
                    .double("TOTK_SHARPNESS")
                    .map_err(|error| fault(error.to_string()))? as f32
                    / 100.0)
                    .clamp(0.0, 1.0),
                sharpen: true,
            },
        })
    } else {
        None
    };
    Ok(Configuration {
        settings,
        scene,
        parameters,
    })
}

fn configure_settings(profile: &Path, page: u64) -> cfg::Result<(cfg::Settings, cfg::Resolution)> {
    let mut settings = cfg::Settings::at_path(&profile.join("totk.ini"))?;
    if !settings.is_set("TOTK_OUTPUT_RES")? {
        settings.set("TOTK_OUTPUT_RES", "1920x1080")?;
    }
    if !settings.is_set("TOTK_FULLSCREEN")? {
        settings.set("TOTK_FULLSCREEN", "1")?;
    }
    let sets = [cfg::PatchSet {
        name: "oot_native1080",
        env: "TOTK_PATCH_OOT_NATIVE1080",
        default_on: false,
    }];
    // The native loader binds exact ExeFS hashes; module loading checks image
    // originals before execution. This switch chooses pre-lifted code, not
    // writes to executable guest memory or an unrelated patch page.
    let mut patches = cfg::PatchTable::with_sets(&settings, &sets, Some(page), &[], |_| None)?;
    let resolution = cfg::Resolution::init(&settings, &mut patches)?;
    Ok((settings, resolution))
}

pub(crate) fn publish(
    space: &crate::map::SharedSpace,
    loaded: &[rt_module::LoadedModule],
    parameters: cfg::SceneParams,
) -> Result<(), Error> {
    let main = loaded
        .iter()
        .find(|module| module.module.name.as_str() == "main")
        .ok_or_else(|| fault("scene parameters require the main module"))?;
    if main.module.base.get().checked_add(main.module.size) != Some(parameters.page)
        || parameters.offset as usize + 8 > memory::PAGE_SIZE as usize
        || loaded.iter().any(|module| {
            parameters.page >= module.module.base.get()
                && parameters.page < module.module.base.get() + module.module.size
        })
    {
        return Err(fault(
            "generated scene parameter page overlaps a module or differs from the lifted main boundary",
        ));
    }
    let mut space = space
        .lock()
        .map_err(|_| fault("guest memory lock poisoned"))?;
    space
        .install_image(
            memory::ModuleImage {
                name: "generated-scene-parameters",
                base: memory::GuestAddr::new(parameters.page),
                size: memory::PAGE_SIZE,
                text_end: 0,
                data_off: 0,
            },
            &[0; memory::PAGE_SIZE as usize],
        )
        .map_err(Error::Memory)?;
    space
        .write(
            memory::GuestAddr::new(parameters.page + u64::from(parameters.offset)),
            &parameters.bytes(),
        )
        .map_err(Error::Memory)
}

fn fault(detail: impl Into<String>) -> Error {
    Error::Boot(BootFault::Native {
        detail: detail.into(),
    })
}
