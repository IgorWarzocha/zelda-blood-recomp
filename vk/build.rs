//! Build owned Vulkan shaders; no guest inputs or reference runtime tools.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let root = PathBuf::from("src/gpu/game/graphics/multisample");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let compile = |file: &str, name: &str, defines: &[String]| {
        let input = root.join(file);
        println!("cargo:rerun-if-changed={}", input.display());
        let mut command = Command::new("glslangValidator");
        command.args(["-V", "--target-env", "vulkan1.3", "-Os"]);
        command
            .args(defines)
            .arg(&input)
            .arg("-o")
            .arg(out.join(name));
        let result = command
            .output()
            .expect("glslangValidator is required to build Vulkan multisample transfer shaders");
        assert!(
            result.status.success(),
            "{}: {}{}",
            input.display(),
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    };
    compile("transfer.vert", "ms-transfer.vert.spv", &[]);
    for upload in 0..=1 {
        for component in [2, 3, 4] {
            compile(
                "transfer.frag",
                &format!("ms-transfer-{upload}-{component}.frag.spv"),
                &[format!("-DUPLOAD={upload}"), format!("-DMODE={component}")],
            );
        }
    }
    let input = PathBuf::from("src/gpu/game/native/mesh_arguments.comp");
    println!("cargo:rerun-if-changed={}", input.display());
    let result = Command::new("glslangValidator")
        .args(["-V", "--target-env", "vulkan1.3", "-Os"])
        .arg(&input)
        .arg("-o")
        .arg(out.join("native-mesh-arguments.comp.spv"))
        .output()
        .expect("glslangValidator is required to build native mesh argument conversion");
    assert!(
        result.status.success(),
        "{}: {}{}",
        input.display(),
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    for name in ["prepare", "pyramid", "motion", "camera"] {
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
