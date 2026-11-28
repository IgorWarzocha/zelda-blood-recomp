//! Build owned Vulkan shaders; no guest inputs or reference runtime tools.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    for name in ["prepare", "motion", "camera"] {
        let input = if name == "camera" {
            PathBuf::from("src/gpu/game/scene/camera.comp")
        } else {
            PathBuf::from(format!("src/gpu/game/scene/motion/scene_{name}.comp"))
        };
        println!("cargo:rerun-if-changed={}", input.display());
        let result = Command::new("glslangValidator")
            .args(["-V", "--target-env", "vulkan1.3", "-Os"])
            .arg(&input)
            .arg("-o")
            .arg(out.join(format!("scene-{name}.comp.spv")))
            .output()
            .expect("glslangValidator is required to build native scene motion preparation");
        assert!(
            result.status.success(),
            "{}: {}{}",
            input.display(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
