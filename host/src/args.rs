//! ExeFS, RomFS, and FSR asset directories on the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::Error;

pub const USAGE: &str = "\
Usage: host <exefs-dir> <romfs-dir> <fsr-assets>

exefs-dir contains prepared main, subsdk0, and sdk.
romfs-dir contains index.json and romfs.bin. The image may be a link; it is not read.
fsr-assets is the FSR 4.1.1 INT8 directory, with t1080_m0 and the other sets.

This diagnostic runner loads the RomFS index, builds the FSR device, maps the
modules and runs startup instructions. It stops on missing services or compiled
guest bodies. It does not run the compiled game or open a game window.
";

pub enum Command {
    Help,
    Launch {
        exefs: PathBuf,
        romfs: PathBuf,
        fsr: PathBuf,
    },
}

pub fn parse<I>(args: I) -> Result<Command, Error>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(Command::Help);
    }
    if args.len() != 3 {
        return Err(Error::Usage);
    }
    Ok(Command::Launch {
        exefs: PathBuf::from(&args[0]),
        romfs: PathBuf::from(&args[1]),
        fsr: PathBuf::from(&args[2]),
    })
}
