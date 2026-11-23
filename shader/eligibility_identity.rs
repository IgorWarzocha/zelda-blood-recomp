//! Archive classification is a frontend/receipt contract, not an executable.
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn identity() -> String {
    fn collect(root: &Path, files: &mut Vec<PathBuf>) {
        println!("cargo:rerun-if-changed={}", root.display());
        for entry in fs::read_dir(root).expect("read native frontend sources") {
            let path = entry.expect("native frontend source entry").path();
            if path.is_dir() {
                if path
                    .file_name()
                    .is_some_and(|name| name == "emit" || name == "bin")
                {
                    continue;
                }
                collect(&path, files);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    let mut files: Vec<PathBuf> = [
        "eligibility_identity.rs",
        "Cargo.toml",
        "../Cargo.lock",
        "../ampere-spirv/Cargo.toml",
        "src/native/eligibility.rs",
        "src/native/artifact_codec.rs",
        "src/native.rs",
        "src/sha256.rs",
    ]
    .map(PathBuf::from)
    .into();
    collect(Path::new("../ampere-spirv/src"), &mut files);
    // Source::analysis -> DecodedSource -> Prepared::decode is the checked
    // frontend boundary. lib.rs only wires exports and compile/emit; the
    // generic image layout and SPIR-V writer do not change decode eligibility.
    // Keep all frontend/interface/schema dependencies conservatively: an
    // unsupported instruction must never inherit an older successful receipt.
    files.retain(|path| {
        ![
            "../ampere-spirv/src/lib.rs",
            "../ampere-spirv/src/spirv.rs",
            "../ampere-spirv/src/interface/images/generic.rs",
        ]
        .iter()
        .any(|excluded| path == Path::new(excluded))
    });
    files.sort();
    let mut bytes = b"NATIVE-ARCHIVE-ELIGIBILITY-FRONTEND-1".to_vec();
    for path in files {
        println!("cargo:rerun-if-changed={}", path.display());
        let name = path.to_string_lossy();
        bytes.extend_from_slice(&(name.len() as u64).to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        let digest =
            crate::sha256::sha256(&fs::read(&path).expect("read native eligibility contract"));
        bytes.extend_from_slice(&crate::eligibility_source_digest(&path, digest));
    }
    crate::sha256::sha256(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
