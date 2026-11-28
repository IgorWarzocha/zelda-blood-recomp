//! Offline shader preparation. Uses the live compiler store, never a GPU or guest.
#![deny(unsafe_code)]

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

use target::CpuPreparationTarget;

type Error = String;

fn main() -> std::process::ExitCode {
    if let Some(status) = isolated::worker() {
        return status;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--compiler-id" => {
            println!("{}", n::compiler_identity());
            return std::process::ExitCode::SUCCESS;
        }
        _ => {}
    }
    match request::run(&args) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::from(2),
        Err(error) => {
            eprintln!("prepare-shaders: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
