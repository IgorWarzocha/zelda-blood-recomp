//! Offline shader preparation. Uses the live compiler store, never a GPU or guest.
#![deny(unsafe_code)]

fn main() -> std::process::ExitCode {
    if let Some(status) = shader_prep::startup_worker() {
        return status;
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--compiler-id" => {
            println!("{}", shader::native::compiler_identity());
            return std::process::ExitCode::SUCCESS;
        }
        _ => {}
    }
    match shader_prep::run_cli(&args) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::from(2),
        Err(error) => {
            eprintln!("prepare-shaders: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
