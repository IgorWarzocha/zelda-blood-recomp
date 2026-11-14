//! Compile the owned GPU temporal-consumer shader, not private FSR assets.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let input = "src/temporal.comp";
    println!("cargo:rerun-if-changed={input}");
    let output =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("temporal.comp.spv");
    let result = Command::new("glslangValidator")
        .args(["-V", "--target-env", "vulkan1.3", "-Os", input, "-o"])
        .arg(output)
        .output()
        .expect("glslangValidator is required for FSR GPU temporal constants");
    assert!(
        result.status.success(),
        "{input}: {}{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}
