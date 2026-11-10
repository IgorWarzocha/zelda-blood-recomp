use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-check-cfg=cfg(ampere_native)");
    println!("cargo:rerun-if-env-changed=CXX");
    println!("cargo:rerun-if-changed=native/ampere.cpp");
    let include =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("vendor/eglantine");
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
