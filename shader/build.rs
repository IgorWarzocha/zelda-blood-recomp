use std::{env, path::PathBuf, process::Command};

#[path = "src/sha256.rs"]
mod sha256;

fn compiler_identity(include: &std::path::Path) -> String {
    fn collect(path: &std::path::Path, files: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(path).expect("read native compiler sources") {
            let path = entry.expect("native compiler source entry").path();
            if path.is_dir() {
                collect(&path, files);
            } else {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(include, &mut files);
    files.extend(
        [
            "build.rs",
            "native/ampere.cpp",
            "src/ampere/mod.rs",
            "src/ampere/mesh.rs",
            "src/ampere/ffi.rs",
        ]
        .map(PathBuf::from),
    );
    files.sort();
    let mut bytes = Vec::new();
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let data = std::fs::read(&path).expect("read native compiler source");
        // A path-independent ordered sequence of file digests identifies the
        // actual compiler inputs, not a stale declared vendor version.
        bytes.extend_from_slice(&sha256::sha256(&data));
    }
    sha256::sha256(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn main() {
    println!("cargo:rustc-check-cfg=cfg(ampere_native)");
    println!("cargo:rerun-if-env-changed=CXX");
    println!("cargo:rerun-if-changed=native/ampere.cpp");
    let include =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("vendor/eglantine");
    println!(
        "cargo:rustc-env=ZELDA_AMPERE_ID={}",
        compiler_identity(&include)
    );
    println!("cargo:rerun-if-changed={}", include.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let object = out.join("ampere.o");
    let status = Command::new(env::var_os("CXX").unwrap_or("clang++".into()))
        .args([
            "-std=c++20",
            "-O2",
            "-fPIC",
            "-c",
            "native/ampere.cpp",
            "-I",
        ])
        .arg(include)
        .arg("-o")
        .arg(&object)
        .status()
        .expect("start Ampere compiler");
    assert!(status.success(), "Ampere adapter compilation failed");
    let status = Command::new("ar")
        .arg("crs")
        .arg(out.join("libzelda_ampere.a"))
        .arg(object)
        .status()
        .expect("start archiver");
    assert!(status.success(), "Ampere adapter archive failed");
    println!("cargo:rustc-cfg=ampere_native");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=zelda_ampere");
    println!("cargo:rustc-link-lib=dylib=stdc++");
}
