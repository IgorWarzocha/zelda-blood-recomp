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
    files.extend(
        [
            "../ampere-spirv/Cargo.toml",
            "native_identity.rs",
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
