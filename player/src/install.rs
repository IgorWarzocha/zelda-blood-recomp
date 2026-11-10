//! Register the menu with the window thread. Does not open a window or a device.

use input::set_tick;

use crate::{Error, Session, runtime};
use std::path::Path;

pub fn install(profile: &Path, fsr_assets: &Path) -> Result<(), Error> {
    std::fs::create_dir_all(profile).map_err(|error| Error::Storage {
        path: profile.to_path_buf(),
        detail: error.to_string(),
    })?;
    let settings = cfg::Settings::at_path(&profile.join("totk.ini"))?;
    let session = Session::new(
        settings,
        profile.join("perf-log.txt"),
        fsr_assets.to_path_buf(),
    );
    session.validate_consumer()?;
    session.mirror_input(true)?;
    session.mirror_audio()?;
    runtime::install(session)?;
    set_tick(runtime::tick);
    Ok(())
}
