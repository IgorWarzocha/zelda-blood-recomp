//! Build the masked color and stencil clear shaders. No guest inputs.
use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let compile = |source: &str, name: &str, defines: &[&str]| {
        println!("cargo:rerun-if-changed={source}");
        let result = Command::new("glslangValidator")
            .args(["-V", "--target-env", "vulkan1.3", "-Os"])
            .args(defines)
            .arg(source)
            .arg("-o")
            .arg(out.join(name))
            .output()
            .expect("glslangValidator is required to build the clear shaders");
        assert!(
            result.status.success(),
            "{source}: {}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    };
    compile("shaders/color_clear.vert", "color-clear.vert.spv", &[]);
    for class in 0..3 {
        compile(
            "shaders/color_clear.frag",
            &format!("color-clear-{class}.frag.spv"),
            &[&format!("-DCLASS={class}")],
        );
    }
    compile("shaders/stencil_clear.vert", "stencil-clear.vert.spv", &[]);
    compile("shaders/stencil_clear.frag", "stencil-clear.frag.spv", &[]);
}
