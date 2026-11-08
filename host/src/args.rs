//! The ExeFS directory on the command line.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::error::Error;

pub const USAGE: &str = "\
Usage: host <exefs-dir>

Place and seal main, subsdk0, and sdk, map them into the guest window,
schedule the main thread, and call nn::init::Start.

Start's second callback runs each module's DT_INIT. Start then calls nnMain.
Those guest addresses need lifted native bodies. This process does not open
a window.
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
