//! The ExeFS directory on the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::Error;

pub const USAGE: &str = "\
Usage: host <exefs-dir>

Place and seal main, subsdk0, and sdk from a prepared ExeFS directory.
The process then exits. It does not map the guest, call DT_INIT or nnMain,
open a window, or present a Vulkan frame.
";

pub enum Command {
    Help,
    Exefs(PathBuf),
}

pub fn parse<I>(args: I) -> Result<Command, Error>
where
    I: IntoIterator<Item = OsString>,
{
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Err(Error::Usage);
    };
    if args.next().is_some() {
        return Err(Error::Usage);
    }
    if first == "--help" || first == "-h" {
        return Ok(Command::Help);
    }
    Ok(Command::Exefs(PathBuf::from(first)))
}
