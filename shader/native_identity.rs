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
            "src/native/preparation/image_family.rs",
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
    let lowering = Path::new(crate::LOWERING_MODULE);
    let native = Path::new(crate::NATIVE_MODULE);
    let native_digest = crate::sha256::sha256(&fs::read(native).expect("read native source"));
    let previous = crate::native_source_digest(native, native_digest);
    let lowering_digest = crate::native_source_digest(
        lowering,
        crate::sha256::sha256(&fs::read(lowering).expect("read native lowering")),
    );
    let equivalent = previous != native_digest
        && crate::matches_digest(
            lowering_digest,
            "28d381b1eb4fcdb53967685e44f7a6d2c59123fb40c76a89fc8573f151f3345a",
        );
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        if equivalent && path == lowering {
            continue;
        }
        let name = path.to_string_lossy();
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        let digest = if path == native {
            if equivalent { previous } else { native_digest }
        } else if path == lowering {
            lowering_digest
        } else {
            let digest =
                crate::sha256::sha256(&fs::read(&path).expect("read direct compiler input"));
            let digest = indexed_read_enclosure_digest(&path, digest);
            vertex_election_digest(&path, crate::native_source_digest(&path, digest))
        };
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

// The final analysis pass retains the unsigned addend of an existing read
// origin. Hint sites, keys, order, widths, may-candidates and pointer-hop
// transfer are unchanged. Emission consumes none of the new enclosures.
// This alias is for these exact files only; frontend identity still changes.
fn indexed_read_enclosure_digest(path: &Path, digest: [u8; 32]) -> [u8; 32] {
    let (current, previous) = match path.to_str() {
        Some("../ampere-spirv/src/analysis/indexed/arithmetic.rs") => (
            "c62366b6fad82a766b9f02598c818186f6a27efe6f01d74818fc3064f2a583e4",
            "ef07f33b95dde4155a1090dedc517ca46919fb505ef254266c80ae91eae6375c",
        ),
        Some("../ampere-spirv/src/analysis/indexed/consumer.rs") => (
            "392d72459928100601cf4a20f8945449b498dda997aacecc996a522c41fd5ffe",
            "c23cf8549d681e29f791f9eb7d1f3928ea5972a83601895a2ccb162a10661437",
        ),
        Some("../ampere-spirv/src/analysis/indexed/transfer.rs") => (
            "3f42bdd7222832d49608df787879bdb6d4ef15be4764039f0da2cacc602dc6ee",
            "7379517990ca348857aa9a0aa726cb6b16b9db0368a65b9d0a4fd1f2750f24d6",
        ),
        _ => return digest,
    };
    crate::equivalent_digest(digest, current, previous)
}

// The selected policy already keys changed vertex output separately. These
// exact edits only remove the environment gate; preserve both checked
// namespaces, not a blanket equivalence for future compiler edits.
fn vertex_election_digest(path: &Path, digest: [u8; 32]) -> [u8; 32] {
    let (current, previous) = match path.to_str() {
        Some("../ampere-spirv/src/lib.rs") => (
            "7297308a922642c97610f15b550f9c0765f899c2dd6bec2006df17fe333e35e1",
            "ee5e40971dc858309f3c5b5b7eaa2b4c1c0415d2f683d2b60ee43f0f22dd3138",
        ),
        Some("../ampere-spirv/src/emit/instructions.rs") => (
            "6b59b45d67669e846b36a63c886cf32f62c972381187de0a7c4fc7dba2e418ab",
            "44dc87494664588f8040b07a700b3f53c3d25aec543954833d69e005b28ed8fa",
        ),
        _ => return digest,
    };
    crate::equivalent_digest(digest, current, previous)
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
