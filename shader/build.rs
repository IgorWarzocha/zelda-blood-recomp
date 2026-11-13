use std::{env, path::PathBuf, process::Command};

mod discovery_identity;
mod native_identity;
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
    collect(std::path::Path::new("native/patches"), &mut files);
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

fn prepare_native(source: &std::path::Path, out: &std::path::Path) -> PathBuf {
    fn copy(source: &std::path::Path, dest: &std::path::Path) {
        std::fs::create_dir_all(dest).expect("create native compiler build copy");
        for entry in std::fs::read_dir(source).expect("read native compiler bundle") {
            let entry = entry.expect("native compiler bundle entry");
            let target = dest.join(entry.file_name());
            if entry.path().is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).expect("copy native compiler source");
            }
        }
    }
    let include = out.join("eglantine");
    if include.exists() {
        std::fs::remove_dir_all(&include).expect("replace native compiler build copy");
    }
    copy(source, &include);
    let mut patches = std::fs::read_dir("native/patches")
        .expect("read native compiler patches")
        .map(|entry| entry.expect("native compiler patch entry").path())
        .collect::<Vec<_>>();
    patches.sort();
    for patch in patches {
        for check in [true, false] {
            let mut command = Command::new("git");
            command
                .current_dir(out)
                .args(["apply", "--verbose", "--directory=eglantine"]);
            if check {
                command.arg("--check");
            }
            command.arg(patch.canonicalize().expect("native compiler patch path"));
            // The disposable include tree must not discover the enclosing repository.
            command.env(
                "GIT_CEILING_DIRECTORIES",
                out.parent().expect("build parent"),
            );
            command.env("LC_ALL", "C");
            for name in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
                "GIT_INDEX_FILE",
                "GIT_PREFIX",
            ] {
                command.env_remove(name);
            }
            let result = command.output().expect("apply native compiler patch");
            let log = String::from_utf8_lossy(&result.stderr);
            assert!(
                result.status.success() && !log.contains("Skipped patch"),
                "native compiler patch {}: {log}",
                patch.display()
            );
        }
    }
    include
}

fn main() {
    println!(
        "cargo:rustc-env=ZELDA_ARCHIVE_DISCOVERY_ID={}",
        discovery_identity::identity()
    );
    println!(
        "cargo:rustc-env=ZELDA_DIRECT_COMPILER_ID={}",
        native_identity::identity()
    );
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
    let include = prepare_native(&include, &out);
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
