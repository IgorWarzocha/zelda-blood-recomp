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
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(Path::new("../ampere-spirv/src"), &mut files);
    collect(Path::new("src/native"), &mut files);
    // Hash emission, ABI and serialization, not preparation APIs, cache owners
    // or process scheduling. Optimizer transform code stays in this set;
    // policy.rs has its own constrained-policy key and flags/tools below.
    files.retain(|path| {
        ![
            "src/native/artifact_store.rs",
            "src/native/cache.rs",
            "src/native/cache/shared.rs",
            "src/native/eligibility.rs",
            "src/native/persistence.rs",
            "src/native/preparation.rs",
            "src/native/preparation/cold.rs",
            "src/native/preparation/graphics_requests.rs",
            "src/native/preparation/product_files.rs",
            "src/native/preparation/source_analysis.rs",
            "src/native/preparation/source_analysis/demand.rs",
            "src/native/preparation/source_analysis/flight.rs",
            "src/native/preparation/source_analysis/known.rs",
            "src/native/preparation/source_analysis/progress.rs",
            "src/native/preparation/source_owners.rs",
            "src/native/preparation/vertex.rs",
            "src/native/prepared.rs",
            "src/native/optimizer.rs",
            "src/native/optimizer/cancellation.rs",
            "src/native/optimizer/process.rs",
            "src/native/optimizer/policy.rs",
            "src/native/optimizer/bounded.rs",
        ]
        .iter()
        .any(|excluded| path == Path::new(excluded))
    });
    files.extend(
        [
            "../ampere-spirv/Cargo.toml",
            "src/native.rs",
            "src/sha256.rs",
        ]
        .map(PathBuf::from),
    );
    files.sort();
    let mut bytes = b"DIRECT-RUST-EMISSION-3:direct-default-opt-in-spirv-opt".to_vec();
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.to_string_lossy();
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        let digest = crate::sha256::sha256(&fs::read(&path).expect("read direct compiler input"));
        bytes.extend_from_slice(&digest);
    }
    optimizer_inputs(&mut bytes);
    let rustc = Command::new(env::var_os("RUSTC").expect("Rust compiler"))
        .arg("--version")
        .arg("--verbose")
        .output()
        .expect("Rust compiler identity");
    assert!(rustc.status.success(), "Rust compiler identity failed");
    // Patch release 1.100.1 (same LLVM 23.1.5) emits identical deterministic SPIR-V.
    const RUSTC_1_100_1: &[u8] = b"rustc 1.100.1 (20ddd0171 2026-11-25)\nbinary: rustc\ncommit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf\ncommit-date: 2026-11-25\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.1\nLLVM version: 23.1.5\n";
    const RUSTC_1_100_0: &[u8] = b"rustc 1.100.0 (0ef1bc386 2026-11-09)\nbinary: rustc\ncommit-hash: 0ef1bc386059596dada8fb65b50425aab2ea637a\ncommit-date: 2026-11-09\nhost: x86_64-unknown-linux-gnu\nrelease: 1.100.0\nLLVM version: 23.1.5\n";
    let rustc_bytes = if rustc.stdout.as_slice() == RUSTC_1_100_1 {
        RUSTC_1_100_0
    } else {
        rustc.stdout.as_slice()
    };
    bytes.extend_from_slice(rustc_bytes);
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
    const NORMAL: &str = "--target-env=vulkan1.4 --preserve-bindings --preserve-interface --preserve-spec-constants -O";
    identity.extend_from_slice(NORMAL.as_bytes());
    println!("cargo:rustc-env=ZELDA_SPIRV_NORMAL_OPTIONS={NORMAL}");
    const DYNAMIC_OFFSETS: &str = "--allow-offset-texture-operand";
    identity.extend_from_slice(DYNAMIC_OFFSETS.as_bytes());
    println!("cargo:rustc-env=ZELDA_SPIRV_DYNAMIC_OFFSET_OPTIONS={DYNAMIC_OFFSETS}");
    let help = Command::new(find("spirv-opt"))
        .arg("--help")
        .output()
        .expect("read maintained optimization pipeline");
    assert!(help.status.success(), "SPIRV-Tools help failed");
    let help = String::from_utf8(help.stdout).expect("optimizer help UTF-8");
    let performance = help
        .split_once("  -O\n")
        .and_then(|(_, rest)| rest.split_once("  -Os\n"))
        .expect("maintained -O pass list")
        .0;
    let mut replaced = 0;
    let passes: Vec<_> = performance
        .lines()
        .filter(|line| line.starts_with('\t'))
        .map(|line| {
            let pass = line.trim();
            if pass == "redundancy-elimination" {
                replaced += 1;
                "--local-redundancy-elimination".to_owned()
            } else {
                format!("--{pass}")
            }
        })
        .collect();
    assert!(
        replaced > 0 && !passes.is_empty(),
        "maintained redundancy pass missing"
    );
    let options = passes.join(" ");
    println!("cargo:rustc-env=ZELDA_SPIRV_LARGE_CFG_OPTIONS={options}");
    let policy_path = Path::new("src/native/optimizer/policy.rs");
    println!("cargo:rerun-if-changed={}", policy_path.display());
    let mut policy = fs::read(policy_path).expect("large CFG optimizer policy");
    policy.extend_from_slice(options.as_bytes());
    let policy: String = crate::sha256::sha256(&policy)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    println!("cargo:rustc-env=ZELDA_SPIRV_LARGE_CFG_POLICY={policy}");
    // The installed CLI does not forward maintenance8's validator option.
    // Use the maintained public API in an owned, process-isolated executable.
    let source = Path::new("native/optimizer.cpp");
    println!("cargo:rerun-if-changed={}", source.display());
    println!("cargo:rerun-if-env-changed=CXX");
    let native_optimizer =
        PathBuf::from(env::var_os("OUT_DIR").expect("build output")).join("native-spirv-opt");
    let cxx = env::var_os("CXX").unwrap_or("clang++".into());
    track_compiler(&cxx);
    // Keep the selected spelling: compiler drivers can interpret argv[0].
    let built = Command::new(cxx)
        .args(["-std=c++20", "-O2"])
        .arg(source)
        .args(["-lSPIRV-Tools-opt", "-lSPIRV-Tools", "-o"])
        .arg(&native_optimizer)
        .status()
        .expect("build native optimizer");
    assert!(built.success(), "native optimizer build failed");
    identity.extend_from_slice(&crate::sha256::sha256(
        &fs::read(source).expect("native optimizer source"),
    ));
    for (name, path) in [
        ("OPT", find("spirv-opt")),
        (
            "NATIVE_OPT",
            native_optimizer
                .canonicalize()
                .expect("native optimizer path"),
        ),
        ("VAL", find("spirv-val")),
        ("OPT_LIBRARY", libdir.join("libSPIRV-Tools-opt.so")),
        ("CORE_LIBRARY", libdir.join("libSPIRV-Tools.so")),
    ] {
        // The owned executable is an output, rebuilt by this script. Watching
        // its fresh mtime as an input makes the script invalidate itself. Its
        // exact bytes still belong to the identity and runtime validation.
        if name != "NATIVE_OPT" {
            println!("cargo:rerun-if-changed={}", path.display());
        }
        let digest =
            crate::sha256::sha256(&fs::read(&path).expect("read SPIRV-Tools compiler input"));
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        // Exclude host-compiled native-spirv-opt ELF bytes from cross-machine compiler identity
        // (optimizer.cpp source and SPIRV-Tools shared libraries are already hashed above, and
        // Mode::Direct bypasses spirv-opt). Keep ZELDA_SPIRV_NATIVE_OPT_HASH for local verification.
        if name != "NATIVE_OPT" {
            identity.extend_from_slice(&digest);
        }
        println!("cargo:rustc-env=ZELDA_SPIRV_{name}_PATH={}", path.display());
        println!("cargo:rustc-env=ZELDA_SPIRV_{name}_HASH={hex}");
    }
}

fn track_compiler(program: &std::ffi::OsStr) {
    use std::os::unix::fs::PermissionsExt;

    let program = Path::new(program);
    let selected = if program.components().count() > 1 {
        program.to_path_buf()
    } else {
        env::split_paths(&env::var_os("PATH").expect("C++ compiler PATH"))
            .map(|directory| directory.join(program))
            .find(|path| {
                fs::metadata(path).is_ok_and(|metadata| {
                    metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
                })
            })
            .expect("C++ compiler executable is missing")
    };
    // CXX/PATH changes are tracked separately. Keep both the selected path
    // and its real binary so symlink retargeting and in-place tool updates
    // remain build inputs without adding new bytes to the emission identity.
    println!("cargo:rerun-if-changed={}", selected.display());
    let resolved = selected.canonicalize().expect("canonical C++ compiler");
    if resolved != selected {
        println!("cargo:rerun-if-changed={}", resolved.display());
    }
}
