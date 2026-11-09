//! Host entry for a prepared ExeFS, its RomFS, and FSR 4.1.1 assets.
//!
//! The lifter assigns bases. `rt-module` relocates and seals `main`, `subsdk0`,
//! and `sdk`. This process loads the RomFS, builds the FSR device, maps those
//! images, schedules the main thread, and calls `nn::init::Start`.

#![deny(unsafe_code)]

#[allow(unsafe_code)]
mod active;
mod args;
mod boot;
mod callbacks;
mod content;
#[allow(unsafe_code)]
mod ctors;
#[allow(unsafe_code)]
mod dispatch;
mod enter;
mod error;
#[allow(unsafe_code)]
mod exclusive;
mod exefs;
mod fault;
#[allow(unsafe_code)]
mod guest_run;
#[allow(unsafe_code)]
mod ipc_svc;
#[allow(unsafe_code)]
mod lifted;
#[allow(unsafe_code)]
mod lifted_expr;
#[allow(unsafe_code)]
mod lifted_op;
mod map;
mod memory_svc;
mod npdm;
mod place;
mod plan;
#[allow(unsafe_code)]
mod query_svc;
mod report;
mod schedule;
#[allow(unsafe_code)]
mod svc;
mod ticks;

#[cfg(test)]
#[allow(unsafe_code)]
mod entry_test;
#[cfg(test)]
mod runner_test;

use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;

use error::Error;

fn main() -> ExitCode {
    match args::parse(std::env::args_os().skip(1)) {
        Ok(args::Command::Help) => {
            print!("{}", args::USAGE);
            ExitCode::SUCCESS
        }
        Ok(args::Command::Launch { exefs, romfs, fsr }) => match run(&exefs, &romfs, &fsr) {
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

fn run(exefs: &Path, romfs: &Path, fsr_assets: &Path) -> Result<(), Error> {
    eprintln!(
        "host: diagnostic startup runner; compiled guest execution and game rendering are not linked"
    );
    player::install();
    let ready = content::Ready::open(romfs, fsr_assets)?;
    let mut out = io::stdout().lock();
    writeln!(
        out,
        "romfs {} files from {}",
        ready.rom_files(),
        romfs.display()
    )
    .map_err(|err| Error::Report(err.to_string()))?;
    writeln!(
        out,
        "fsr {} {} {}",
        ready.device(),
        ready.asset_set(),
        fsr_assets.display()
    )
    .map_err(|err| Error::Report(err.to_string()))?;
    out.flush().map_err(|err| Error::Report(err.to_string()))?;
    drop(out);
    let modules = exefs::prepared(exefs)?;
    npdm::check(exefs)?;
    let layout = place::layout(&modules)?;
    let (loaded, symbols) =
        rt_module::load_symbols(exefs, &layout, rt_module::RelocationBindings::NONE)?;
    let mut progress = report::Progress::default();
    let result = boot::run(&loaded, &symbols, &mut progress);
    report::write(&mut io::stdout(), exefs, &loaded, &progress)?;
    drop(ready);
    result
}
