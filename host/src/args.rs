//! ExeFS, RomFS, and FSR asset directories on the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::Error;

pub const USAGE: &str = "\
Usage: host <exefs-dir> <romfs-dir> <fsr-assets> [--native-code <library.so>] [--profile <directory>] [--translator <totk_xlate>]

exefs-dir contains prepared main, subsdk0, and sdk.
romfs-dir contains index.json and romfs.bin. The image may be a link.
fsr-assets is the FSR 4.1.1 INT8 directory, with t1080_m0 and the other sets.

native-code defaults to build/compiled-guest/oot-update.so. It must be built from
matching generated guest code; there is no interpreter fallback.
profile defaults to build/profile-rust, separate from the C version's saves.
translator defaults to TOTK_SHADER_TRANSLATOR or build/xlate/totk_xlate.
Unsupported runtime or graphics operations stop with a named error.
";

pub enum Command {
    Help,
    Launch {
        exefs: PathBuf,
        romfs: PathBuf,
        fsr: PathBuf,
        native: PathBuf,
        profile: PathBuf,
        translator: PathBuf,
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
    if args.len() < 3 {
        return Err(Error::Usage);
    }
    let mut native = PathBuf::from("build/compiled-guest/oot-update.so");
    let mut profile = PathBuf::from("build/profile-rust");
    let mut translator = std::env::var_os("TOTK_SHADER_TRANSLATOR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("build/xlate/totk_xlate"));
    let mut options = args[3..].chunks_exact(2);
    for option in &mut options {
        if option[0] == "--native-code" {
            native = PathBuf::from(&option[1]);
        } else if option[0] == "--profile" {
            profile = PathBuf::from(&option[1]);
        } else if option[0] == "--translator" {
            translator = PathBuf::from(&option[1]);
        } else {
            return Err(Error::Usage);
        }
    }
    if !options.remainder().is_empty()
        || native.as_os_str().is_empty()
        || profile.as_os_str().is_empty()
        || translator.as_os_str().is_empty()
    {
        return Err(Error::Usage);
    }
    Ok(Command::Launch {
        exefs: PathBuf::from(&args[0]),
        romfs: PathBuf::from(&args[1]),
        fsr: PathBuf::from(&args[2]),
        native,
        profile,
        translator,
    })
}
