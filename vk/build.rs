//! Build owned Vulkan shaders; no guest inputs or reference runtime tools.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let shaders = [
        (
            PathBuf::from("src/gpu/game/scene/motion/scene_prepare.comp"),
            "scene-prepare.comp.spv",
        ),
        (
            PathBuf::from("src/gpu/game/scene/motion/scene_motion.comp"),
            "scene-motion.comp.spv",
        ),
        (
            PathBuf::from("src/gpu/game/scene/camera.comp"),
            "scene-camera.comp.spv",
        ),
        (
            PathBuf::from("src/gpu/game/graphics/astc/bc7.comp"),
            "astc-bc7.comp.spv",
        ),
    ];
    for (input, output) in shaders {
        println!("cargo:rerun-if-changed={}", input.display());
        let result = Command::new("glslangValidator")
            .args(["-V", "--target-env", "vulkan1.3", "-Os"])
            .arg(&input)
            .arg("-o")
            .arg(out.join(output))
            .output()
            .expect("glslangValidator is required to build native Vulkan shaders");
        assert!(
            result.status.success(),
            "{}: {}{}",
            input.display(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
