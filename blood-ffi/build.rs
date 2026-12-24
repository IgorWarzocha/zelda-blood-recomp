//! Builds `blood/ffi` (`zelda_ffi`) into `$OUT_DIR/libzelda_blood.a` and links it.
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_blood() -> PathBuf {
    if let Some(explicit) = env::var_os("BLOOD") {
        return PathBuf::from(explicit);
    }
    if let Ok(path) = env::var("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join("blood");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if let Some(home) = env::var_os("HOME") {
        let candidate = PathBuf::from(home).join(".blood/bin/blood");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("blood compiler not found (checked $BLOOD, $PATH, $HOME/.blood/bin/blood)");
}

fn watch_tree(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".blood" || name == "target" || name == "build" {
            continue;
        }
        if path.is_dir() {
            watch_tree(&path);
        } else if matches!(path.extension().and_then(|e| e.to_str()), Some("blood")) {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn main() {
    println!("cargo:rerun-if-env-changed=BLOOD");
    println!("cargo:rerun-if-env-changed=BLOOD_OPT");
    println!("cargo:rerun-if-env-changed=BLOOD_LTO");
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let blood_dir = manifest_dir
        .parent()
        .expect("workspace root")
        .join("blood");
    watch_tree(&blood_dir);

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    let archive = out_dir.join("libzelda_blood.a");
    let header = out_dir.join("zelda_blood.h");
    let blood = find_blood();

    let profile = env::var("PROFILE").unwrap_or_default();
    let mut cmd = Command::new(&blood);
    cmd.current_dir(&blood_dir).args(["build", "zelda_ffi"]);
    if profile == "release" {
        let opt = env::var("BLOOD_OPT").unwrap_or_else(|_| "3".to_string());
        let lto = env::var("BLOOD_LTO").unwrap_or_else(|_| "thin".to_string());
        cmd.args(["--release", "--opt", &opt, "--lto", &lto]);
    } else {
        cmd.arg("--dev");
    }
    cmd.args(["--emit", "staticlib", "--emit-header"])
        .arg(&header)
        .arg("-o")
        .arg(&archive);

    let status = cmd
        .status()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", blood.display()));
    assert!(
        status.success(),
        "blood build zelda_ffi failed with status {status}"
    );

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=zelda_blood");
}
