//! Host entry for a prepared ExeFS directory.
//!
//! The lifter assigns bases from NSO image sizes. `rt-module` relocates and
//! seals `main`, `subsdk0`, and `sdk`. This process then exits.

#![forbid(unsafe_code)]

mod args;
mod error;
mod exefs;
mod place;
mod report;

use std::path::Path;
use std::process::ExitCode;

use error::Error;

fn main() -> ExitCode {
    match args::parse(std::env::args_os().skip(1)) {
        Ok(args::Command::Help) => {
            print!("{}", args::USAGE);
            ExitCode::SUCCESS
        }
        Ok(args::Command::Exefs(dir)) => match run(&dir) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("host: {err}");
                ExitCode::from(1)
            }
        },
        Err(Error::Usage) => {
            eprint!("{}", args::USAGE);
            ExitCode::from(2)
        }
        Err(err) => {
            eprintln!("host: {err}");
            ExitCode::from(1)
        }
    }
}

fn run(dir: &Path) -> Result<(), Error> {
    player::install();
    let modules = exefs::prepared(dir)?;
    let layout = place::layout(&modules)?;
    let loaded = rt_module::load(dir, &layout, rt_module::RelocationBindings::NONE)?;
    report::write(&mut std::io::stdout(), dir, &loaded)?;
    Ok(())
}
