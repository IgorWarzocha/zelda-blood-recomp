//! Bases from NSO image sizes, translated into the loader's layout rows.
//!
//! `lifter` and `rt-module` each own a `ModuleName` and a `GuestAddr`. The
//! names match. This file is the bridge.

use lifter::ModuleName as LiftedName;
use rt_module::{GuestAddr, LayoutEntry, ModuleName as LoadedName};

use crate::error::Error;
use crate::exefs::ModuleFile;

pub fn layout(modules: &[ModuleFile]) -> Result<Vec<LayoutEntry>, Error> {
    let mut bytes = Vec::with_capacity(modules.len());
    for module in modules {
        bytes.push(lifter::ModuleBytes {
            name: lifted_name(module.name)?,
            data_off: module.data_off,
            data_len: module.data_len,
            bss_size: module.bss_size,
        });
    }
    let placed = lifter::place_modules(&bytes)?;
    let mut layout = Vec::with_capacity(placed.modules.len());
    for entry in placed.modules {
        layout.push(LayoutEntry {
            name: loaded_name(entry.name),
            base: GuestAddr::new(entry.base.get()),
            size: entry.size,
        });
    }
    Ok(layout)
}

fn lifted_name(name: &str) -> Result<LiftedName, Error> {
    match name {
        "main" => Ok(LiftedName::Main),
        "subsdk0" => Ok(LiftedName::Subsdk0),
        "sdk" => Ok(LiftedName::Sdk),
        other => Err(Error::Unexpected {
            name: other.to_string(),
        }),
    }
}

fn loaded_name(name: LiftedName) -> LoadedName {
    match name {
        LiftedName::Main => LoadedName::Main,
        LiftedName::Subsdk0 => LoadedName::Subsdk0,
        LiftedName::Subsdk1 => LoadedName::Subsdk1,
        LiftedName::Subsdk2 => LoadedName::Subsdk2,
        LiftedName::Subsdk3 => LoadedName::Subsdk3,
        LiftedName::Subsdk4 => LoadedName::Subsdk4,
        LiftedName::Subsdk5 => LoadedName::Subsdk5,
        LiftedName::Subsdk6 => LoadedName::Subsdk6,
        LiftedName::Subsdk7 => LoadedName::Subsdk7,
        LiftedName::Subsdk8 => LoadedName::Subsdk8,
        LiftedName::Subsdk9 => LoadedName::Subsdk9,
        LiftedName::Sdk => LoadedName::Sdk,
    }
}
