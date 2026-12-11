//! ExeFS, RomFS, and FSR asset directories on the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::Error;

pub const USAGE: &str = "\
Usage: host <exefs-dir> <romfs-dir> <fsr-assets> [--native-code <library.so>] [--profile <directory>]
       host --preparation-ui <run-directory>
       host --prepare-pipelines <profile-directory> [--cancel-file <path>] [--selection <path> | --archive-romfs <romfs-dir> [--authored-main <exefs-main>] | --authored-main <exefs-main>]
       host --prepare-pipelines <profile-directory> --authored-shadow-main <exefs-main> --archive-romfs <romfs-dir> [--cancel-file <path>]
       host --compiler-id
       host --check-driver-domains <profile-directory> <domain-key>...

exefs-dir contains prepared main, subsdk0, and sdk.
romfs-dir contains index.json and romfs.bin. The image may be a link.
fsr-assets contains AMD SDK 2.4 Vulkan DLLs and libffx_vk_linux.so.

native-code defaults to build/compiled-guest/oot-rust-native.so.
The Rust-native library must match the prepared ExeFS.
profile defaults to build/profile-rust, separate from the C version's saves.
The host uses native NVN.
Unsupported runtime or graphics operations stop with a named error.
";

pub enum Command {
    Help,
    CompilerId,
    CheckDriverDomains(PathBuf, Vec<[u8; 32]>),
    PreparationUi(PathBuf),
    PreparePipelines {
        profile: PathBuf,
        cancel: Option<PathBuf>,
        input: PreparationInput,
    },
    Launch {
        exefs: PathBuf,
        romfs: PathBuf,
        fsr: PathBuf,
        native: PathBuf,
        profile: PathBuf,
    },
}

pub enum PreparationInput {
    Retained(Option<PathBuf>),
    Archive {
        romfs: PathBuf,
        main: Option<PathBuf>,
    },
    Authored(PathBuf),
    AuthoredShadow {
        main: PathBuf,
        romfs: PathBuf,
    },
}

pub fn parse<I>(args: I) -> Result<Command, Error>
where
    I: IntoIterator<Item = OsString>,
{
    let args: Vec<OsString> = args.into_iter().collect();
    if args.len() == 1 && args[0] == "--compiler-id" {
        return Ok(Command::CompilerId);
    }
    if args.len() >= 3 && args[0] == "--check-driver-domains" && !args[1].is_empty() {
        let mut domains = Vec::new();
        for arg in &args[2..] {
            let text = arg
                .to_str()
                .filter(|s| s.len() == 64 && s.is_ascii())
                .ok_or(Error::Usage)?;
            let mut key = [0; 32];
            for (i, byte) in key.iter_mut().enumerate() {
                *byte =
                    u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).map_err(|_| Error::Usage)?;
            }
            domains.push(key);
        }
        return Ok(Command::CheckDriverDomains(
            PathBuf::from(&args[1]),
            domains,
        ));
    }
    if args.len() == 2 && args[0] == "--preparation-ui" && !args[1].is_empty() {
        return Ok(Command::PreparationUi(PathBuf::from(&args[1])));
    }
    if args.first().is_some_and(|arg| arg == "--prepare-pipelines") {
        if args.get(1).is_none_or(|arg| arg.is_empty()) {
            return Err(Error::Usage);
        }
        let (mut cancel, mut selection, mut romfs, mut main, mut shadow) =
            (None, None, None, None, None);
        let mut options = args[2..].chunks_exact(2);
        for pair in &mut options {
            if pair[1].is_empty() {
                return Err(Error::Usage);
            }
            let owner = if pair[0] == "--cancel-file" {
                &mut cancel
            } else if pair[0] == "--selection" {
                &mut selection
            } else if pair[0] == "--archive-romfs" {
                &mut romfs
            } else if pair[0] == "--authored-main" {
                &mut main
            } else if pair[0] == "--authored-shadow-main" {
                &mut shadow
            } else {
                return Err(Error::Usage);
            };
            if owner.replace(PathBuf::from(&pair[1])).is_some() {
                return Err(Error::Usage);
            }
        }
        if !options.remainder().is_empty() {
            return Err(Error::Usage);
        }
        return Ok(Command::PreparePipelines {
            profile: PathBuf::from(&args[1]),
            cancel,
            input: match (selection, romfs, main, shadow) {
                (None, Some(romfs), main, None) => PreparationInput::Archive { romfs, main },
                (None, None, Some(main), None) => PreparationInput::Authored(main),
                (None, Some(romfs), None, Some(main)) => {
                    PreparationInput::AuthoredShadow { main, romfs }
                }
                (selection, None, None, None) => PreparationInput::Retained(selection),
                _ => return Err(Error::Usage),
            },
        });
    }
    if args.len() == 1 && (args[0] == "--help" || args[0] == "-h") {
        return Ok(Command::Help);
    }
    if args.len() < 3 {
        return Err(Error::Usage);
    }
    let mut native = PathBuf::from("build/compiled-guest/oot-rust-native.so");
    let mut profile = PathBuf::from("build/profile-rust");
    let mut options = args[3..].chunks_exact(2);
    for option in &mut options {
        if option[0] == "--native-code" {
            native = PathBuf::from(&option[1]);
        } else if option[0] == "--profile" {
            profile = PathBuf::from(&option[1]);
        } else {
            return Err(Error::Usage);
        }
    }
    if !options.remainder().is_empty()
        || native.as_os_str().is_empty()
        || profile.as_os_str().is_empty()
    {
        return Err(Error::Usage);
    }
    Ok(Command::Launch {
        exefs: PathBuf::from(&args[0]),
        romfs: PathBuf::from(&args[1]),
        fsr: PathBuf::from(&args[2]),
        native,
        profile,
    })
}
