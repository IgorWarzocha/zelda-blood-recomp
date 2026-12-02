//! Source-owned shader stage preparation for the player and offline producers.
#![deny(unsafe_code)]

pub mod authored;
mod discovery;
mod isolated;
mod recipes;
mod request;
mod sources;
mod stream;
mod target;

use recipes::Recipe;
use shader::native as n;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub use sources::ArchivePair;
pub use stream::{
    ArchiveLibraries, ArchiveStageReport, prepare_archive_stages, prepare_selected_archive_stages,
};
pub use target::CpuPreparationTarget;

type Error = String;

/// Dispatch a memory-admitted cold compilation child before normal CLI parsing.
pub fn startup_worker() -> Option<std::process::ExitCode> {
    isolated::worker()
}

/// Entry point shared with the standalone producer binary.
pub fn run_cli(args: &[String]) -> Result<bool, String> {
    request::run(args)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
