//! Identity of the direct Rust compiler, independent of retired C lowering.
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

pub fn identity() -> String {
    fn collect(root: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(root).expect("read direct compiler sources") {
            let path = entry.expect("direct compiler source entry").path();
            if path.is_dir() {
                collect(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(Path::new("../ampere-spirv/src"), &mut files);
    collect(Path::new("src/native"), &mut files);
    // Admission policy changes throughput, not emitted or optimized SPIR-V.
    files.retain(|path| path != Path::new("src/native/optimizer/slots.rs"));
    files.extend(
        [
            "../ampere-spirv/Cargo.toml",
            "native_identity.rs",
            "build.rs",
            "src/native.rs",
            "src/sha256.rs",
        ]
        .map(PathBuf::from),
    );
    files.sort();
    let mut bytes = b"DIRECT-RUST-COMPILER-1".to_vec();
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.to_string_lossy();
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(&crate::sha256::sha256(
            &fs::read(path).expect("read direct compiler input"),
        ));
    }
    optimizer_inputs(&mut bytes);
    let rustc = Command::new(env::var_os("RUSTC").expect("Rust compiler"))
        .arg("--version")
        .arg("--verbose")
        .output()
        .expect("Rust compiler identity");
    assert!(rustc.status.success(), "Rust compiler identity failed");
    bytes.extend_from_slice(&rustc.stdout);
    bytes.extend_from_slice(env::var("TARGET").expect("target triple").as_bytes());
    crate::sha256::sha256(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn optimizer_inputs(identity: &mut Vec<u8>) {
    println!("cargo:rerun-if-env-changed=PATH");
    let find = |name: &str| {
        env::split_paths(&env::var_os("PATH").expect("compiler tool PATH"))
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("required compiler tool {name} is missing"))
            .canonicalize()
            .expect("canonical compiler tool")
    };
    let result = Command::new("pkg-config")
        .args(["--variable=libdir", "SPIRV-Tools"])
        .output()
        .expect("locate maintained SPIRV-Tools libraries");
    assert!(result.status.success(), "SPIRV-Tools pkg-config failed");
    let libdir = PathBuf::from(
        String::from_utf8(result.stdout)
            .expect("SPIRV-Tools libdir UTF-8")
            .trim(),
    );
    for (name, path) in [
        ("OPT", find("spirv-opt")),
        ("VAL", find("spirv-val")),
        ("OPT_LIBRARY", libdir.join("libSPIRV-Tools-opt.so")),
        ("CORE_LIBRARY", libdir.join("libSPIRV-Tools.so")),
    ] {
        println!("cargo:rerun-if-changed={}", path.display());
        let digest =
            crate::sha256::sha256(&fs::read(&path).expect("read SPIRV-Tools compiler input"));
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        identity.extend_from_slice(&digest);
        println!("cargo:rustc-env=ZELDA_SPIRV_{name}_PATH={}", path.display());
        println!("cargo:rustc-env=ZELDA_SPIRV_{name}_HASH={hex}");
    }
}
