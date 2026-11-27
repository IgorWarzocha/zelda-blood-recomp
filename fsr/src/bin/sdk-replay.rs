//! Replay the existing private Zelda world captures through the official SDK.
//! Diagnostic only: no synthetic inputs, no gameplay scheduling changes.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod sdk_replay;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    sdk_replay::run()
}
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("SDK replay requires x86-64 Linux");
    std::process::exit(1);
}
