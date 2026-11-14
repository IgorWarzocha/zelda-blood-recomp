//! Bind the game's generated resolution alternatives before guest initialization.
use std::path::Path;

use crate::{error::Error, fault::BootFault};
use compiled_guest::NativeGuest;

pub(crate) fn configure(native: &mut NativeGuest, profile: &Path) -> Result<cfg::Settings, Error> {
    let table = native
        .patch_table()
        .map_err(|error| fault(error.to_string()))?;
    let [set] = table.sets.as_slice() else {
        return Err(fault(
            "this game requires its generated oot_native1080 patch table",
        ));
    };
    if set.name != "oot_native1080" || set.env != "TOTK_PATCH_OOT_NATIVE1080" || set.default_on {
        return Err(fault("generated resolution patch contract mismatch"));
    }
    let (settings, enabled) =
        configure_settings(profile, table.page).map_err(|error| fault(error.to_string()))?;
    native
        .configure_patches(&[enabled])
        .map_err(|error| fault(error.to_string()))?;
    eprintln!(
        "resolution: generated oot_native1080={} canvas/scene={} before guest initialization; guest reconstruction and UI retained, presentation uses aspect-fit linear blit",
        enabled,
        if enabled { "1920x1080" } else { "game" },
    );
    Ok(settings)
}

fn configure_settings(profile: &Path, page: u64) -> cfg::Result<(cfg::Settings, bool)> {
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
    Ok((settings, resolution.sizes()?.output.width != 0))
}

fn fault(detail: impl Into<String>) -> Error {
    Error::Boot(BootFault::Native {
        detail: detail.into(),
    })
}
