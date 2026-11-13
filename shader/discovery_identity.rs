//! Input-parser identity, separate from shader emission and artifact namespaces.
pub fn identity() -> String {
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    fn collect(root: &Path, files: &mut Vec<PathBuf>) {
        println!("cargo:rerun-if-changed={}", root.display());
        for entry in fs::read_dir(root).expect("read archive parser sources") {
            let path = entry.expect("archive parser source entry").path();
            if path.is_dir() {
                collect(&path, files);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                files.push(path);
            }
        }
    }
    let mut bytes = b"NATIVE-ARCHIVE-DISCOVERY-1".to_vec();
    let mut files: Vec<PathBuf> = [
        "discovery_identity.rs",
        "Cargo.toml",
        "../Cargo.lock",
        "src/ampere/mod.rs",
        "src/ampere/disk.rs",
        "src/ampere/mesh.rs",
        "src/ampere/provenance.rs",
        "src/identity/mod.rs",
        "src/sha256.rs",
        "src/types.rs",
        "../ampere-spirv/src/sha256.rs",
    ]
    .map(PathBuf::from)
    .into();
    collect(Path::new("src/archive"), &mut files);
    files.sort();
    for path in files {
        let path = path.to_str().expect("archive parser source path");
        println!("cargo:rerun-if-changed={path}");
        bytes.extend_from_slice(&(path.len() as u64).to_le_bytes());
        bytes.extend_from_slice(path.as_bytes());
        bytes.extend_from_slice(&crate::sha256::sha256(
            &std::fs::read(path).expect("read archive discovery contract"),
        ));
    }
    crate::sha256::sha256(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
