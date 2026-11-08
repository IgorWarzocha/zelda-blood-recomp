//! Host entry for a prepared ExeFS directory.
//!
//! The lifter assigns bases. `rt-module` relocates and seals `main`, `subsdk0`,
//! and `sdk`. This process maps those images, schedules the main thread, and
//! calls `nn::init::Start`, which runs `DT_INIT` and then `nnMain`.

#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod active;
mod args;
mod boot;
mod callbacks;
#[allow(unsafe_code)]
mod ctors;
#[allow(unsafe_code)]
mod dispatch;
mod enter;
mod error;
mod exefs;
mod fault;
mod map;
mod npdm;
mod place;
mod plan;
mod report;
mod schedule;

#[cfg(test)]
#[allow(unsafe_code)]
mod entry_test;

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
    npdm::check(dir)?;
    let layout = place::layout(&modules)?;
    let (loaded, symbols) =
        rt_module::load_symbols(dir, &layout, rt_module::RelocationBindings::NONE)?;
    let mut progress = report::Progress::default();
    let result = boot::run(&loaded, &symbols, &mut progress);
    report::write(&mut std::io::stdout(), dir, &loaded, &progress)?;
    result
}
