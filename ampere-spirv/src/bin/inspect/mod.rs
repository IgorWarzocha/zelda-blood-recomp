//! Inspect decoded source analysis facts.
use std::{env::ArgsOs, fs};

pub(super) fn run(mut args: std::iter::Skip<ArgsOs>) -> Result<(), String> {
    let usage = "usage: ampere-spirv inspect <control> <code>";
    let (Some(control), Some(code)) = (args.next(), args.next()) else {
        return Err(usage.into());
    };
    if args.next().is_some() {
        return Err(usage.into());
    }
    let control = fs::read(control).map_err(|e| e.to_string())?;
    let code = fs::read(code).map_err(|e| e.to_string())?;
    let analysis = ampere_spirv::analyze(&control, &code).map_err(|e| e.to_string())?;
    println!("{analysis:#?}");
    Ok(())
}
